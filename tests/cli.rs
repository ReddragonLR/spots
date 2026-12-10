//! M1 acceptance: people and agents run the whole loop through the real CLI and daemon.

use std::{
    io::{BufRead, BufReader, Write},
    path::PathBuf,
    process::{Child, ChildStdout, Command, Stdio},
};

const BIN: &str = env!("CARGO_BIN_EXE_spots");
const TOKEN: &str = "it-token";

struct Daemon {
    child: Child,
    _stdout: BufReader<ChildStdout>, // kept open so the daemon can still print
    url: String,
    home: PathBuf,
}

impl Daemon {
    fn start(name: &str) -> Self {
        let home = std::env::temp_dir().join(format!("spots-it-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let mut child = Command::new(BIN)
            .args(["serve", "--port", "0"])
            .env("SPOTS_HOME", &home)
            .env("SPOTS_TOKEN", TOKEN)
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
        }
    }

    /// `spots <args>` as `actor`, with `stdin` piped in. Ok(stdout) or Err(stderr).
    fn run(&self, actor: &str, token: &str, args: &[&str], stdin: &str) -> Result<String, String> {
        let mut child = Command::new(BIN)
            .args(args)
            .env("SPOTS_URL", &self.url)
            .env("SPOTS_TOKEN", token)
            .env("SPOTS_ACTOR", actor)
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
        "issues[2]{id,title,status,priority,assignee,projects,labels,parent,blocked}:\n  \
         SPOT-1,Bump shared proto,in_progress,none,codex,API|SHO,\"\",null,false\n  \
         SHO-2,Add webhook retry,todo,none,null,SHO,\"\",null,false\n"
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
