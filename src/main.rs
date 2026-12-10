mod client;
mod db;
mod output;
mod server;

use std::{
    error::Error,
    fs, io,
    io::{Read, Write},
    net::{IpAddr, SocketAddr},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use clap::{Parser, Subcommand};
use serde_json::{Value, json};

use client::{Client, seg};
use db::Filter;

const SKILL: &str = include_str!("../skills/spots/SKILL.md");

#[derive(Parser)]
#[command(
    name = "spots",
    version,
    about = "Self-hosted task tracker for you and your agents",
    after_help = "Agents: `spots skill` prints a guide to working with Spots."
)]
struct Cli {
    /// Data directory: database and token [default: ~/.spots]
    #[arg(long, env = "SPOTS_HOME", global = true)]
    home: Option<PathBuf>,
    /// The daemon to talk to
    #[arg(
        long,
        env = "SPOTS_URL",
        default_value = "http://127.0.0.1:7777",
        global = true
    )]
    url: String,
    /// Access token [default: the one in <home>/token]
    #[arg(long, env = "SPOTS_TOKEN", hide_env_values = true, global = true)]
    token: Option<String>,
    /// Who is acting: recorded as an issue's creator, and the assignee for `next --claim`
    #[arg(long = "as", env = "SPOTS_ACTOR", default_value = "me", global = true)]
    actor: String,
    /// Print JSON instead of TOON
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the Spots daemon in the foreground
    Serve {
        #[arg(long, env = "SPOTS_PORT", default_value_t = 7777)]
        port: u16,
        /// Address to listen on. Anything but loopback needs TLS in front of it
        #[arg(long, env = "SPOTS_BIND", default_value = "127.0.0.1")]
        bind: IpAddr,
        /// Hostname to accept besides localhost, e.g. spots.example.com
        #[arg(long, env = "SPOTS_PUBLIC_HOST")]
        public_host: Option<String>,
    },
    /// Open the board in your browser, already signed in
    Open,
    /// Projects that issues belong to
    #[command(subcommand)]
    Project(ProjectCmd),
    /// Create, find and change issues
    #[command(subcommand)]
    Issue(IssueCmd),
    /// The highest-priority issue ready to start: todo, unblocked, no open sub-issues
    Next {
        #[arg(short, long)]
        project: Option<String>,
        #[arg(long)]
        assignee: Option<String>,
        #[arg(long)]
        label: Option<String>,
        /// Also assign it to you (--as) and set it in progress, so no one else picks it.
        /// Skips issues assigned to someone else
        #[arg(long)]
        claim: bool,
    },
    /// Labels in use (they are created the first time an issue uses them)
    Labels,
    /// Saved filters
    #[command(subcommand)]
    View(ViewCmd),
    /// Print the guide for agents working with Spots
    Skill,
}

#[derive(Subcommand)]
enum ProjectCmd {
    /// Projects with their open issue counts
    List,
    /// Create a project; its key prefixes issue ids, as in SHO-12
    Create {
        name: String,
        #[arg(long)]
        key: String,
    },
    /// Rename a project or change its key (existing issue ids keep the old key)
    Set {
        key: String,
        #[arg(long = "key")]
        new_key: Option<String>,
        #[arg(long)]
        name: Option<String>,
    },
}

#[derive(Subcommand)]
enum IssueCmd {
    /// Create an issue. One project gives KEY-n; none or several give SPOT-n
    Create {
        title: String,
        /// Project key; repeat for a cross-project issue. Sub-issues default to the parent's
        #[arg(short, long = "project")]
        projects: Vec<String>,
        /// Markdown; `-` reads it from stdin
        #[arg(short, long)]
        description: Option<String>,
        /// backlog, todo, in_progress, in_review, done or canceled [default: todo]
        #[arg(long)]
        status: Option<String>,
        /// none, urgent, high, medium or low [default: none]
        #[arg(long)]
        priority: Option<String>,
        #[arg(long)]
        assignee: Option<String>,
        /// Repeat for several
        #[arg(short, long = "label")]
        labels: Vec<String>,
        /// Make it a sub-issue of this one
        #[arg(long)]
        parent: Option<String>,
    },
    /// List issues (all but done and canceled, unless --status says otherwise)
    List(Filter),
    /// One issue with its description, sub-issues and blockers
    Show { id: String },
    /// Change an issue
    Update {
        id: String,
        #[arg(long)]
        title: Option<String>,
        /// Markdown; `-` reads it from stdin
        #[arg(short, long)]
        description: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        priority: Option<String>,
        /// `none` unassigns
        #[arg(long)]
        assignee: Option<String>,
        /// Parent issue, or `none` to make it top-level
        #[arg(long)]
        parent: Option<String>,
        #[arg(long)]
        add_label: Vec<String>,
        #[arg(long)]
        remove_label: Vec<String>,
        #[arg(long)]
        add_project: Vec<String>,
        #[arg(long)]
        remove_project: Vec<String>,
    },
    /// Record that another issue must be done first
    Block {
        id: String,
        #[arg(long)]
        by: String,
    },
    /// Remove a blocker
    Unblock {
        id: String,
        #[arg(long)]
        by: String,
    },
    /// Delete an issue for good (its number is never reused)
    Delete { id: String },
}

#[derive(Subcommand)]
enum ViewCmd {
    /// Saved views and their filters
    List,
    /// Save or replace a filter under a name; use it with `issue list --view NAME`
    Save {
        name: String,
        #[command(flatten)]
        filter: Filter,
    },
    Delete {
        name: String,
    },
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = cli.home.clone().unwrap_or_else(default_home);
    let result = match cli.cmd {
        Cmd::Serve {
            port,
            bind,
            public_host,
        } => tokio::runtime::Runtime::new()
            .map_err(Into::into)
            .and_then(|rt| {
                rt.block_on(serve(
                    &home,
                    SocketAddr::new(bind, port),
                    public_host,
                    cli.token,
                ))
            }),
        Cmd::Open => open(&home, &cli.url, cli.token),
        Cmd::Skill => {
            print!("{SKILL}");
            Ok(())
        }
        cmd => call(cmd, &cli.actor)
            .and_then(|(method, path, body)| {
                Client::new(&cli.url, cli.token, &home)?.call(method, &path, body.as_ref())
            })
            .map(|v| println!("{}", output::render(&v, cli.json)))
            .map_err(Into::into),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

type Call = (&'static str, String, Option<Value>);

/// The one API request each client command makes.
fn call(cmd: Cmd, actor: &str) -> Result<Call, String> {
    let get = |path: String| ("GET", path, None);
    let query = |f: &Filter| serde_urlencoded::to_string(f).map_err(|e| e.to_string());
    Ok(match cmd {
        Cmd::Project(ProjectCmd::List) => get("/api/projects".into()),
        Cmd::Project(ProjectCmd::Create { name, key }) => (
            "POST",
            "/api/projects".into(),
            Some(json!({ "name": name, "key": key })),
        ),
        Cmd::Project(ProjectCmd::Set { key, new_key, name }) => (
            "PATCH",
            format!("/api/projects/{}", seg(&key)),
            Some(json!({ "key": new_key, "name": name })),
        ),
        Cmd::Issue(IssueCmd::Create {
            title,
            projects,
            description,
            status,
            priority,
            assignee,
            labels,
            parent,
        }) => (
            "POST",
            "/api/issues".into(),
            Some(json!({
                "title": title,
                "projects": projects,
                "description": stdin_if_dash(description)?.unwrap_or_default(),
                "status": status,
                "priority": priority,
                "assignee": assignee,
                "labels": labels,
                "parent": parent,
                "created_by": actor,
            })),
        ),
        Cmd::Issue(IssueCmd::List(f)) => get(format!("/api/issues?{}", query(&f)?)),
        Cmd::Issue(IssueCmd::Show { id }) => get(format!("/api/issues/{}", seg(&id))),
        Cmd::Issue(IssueCmd::Update {
            id,
            title,
            description,
            status,
            priority,
            assignee,
            parent,
            add_label,
            remove_label,
            add_project,
            remove_project,
        }) => (
            "PATCH",
            format!("/api/issues/{}", seg(&id)),
            Some(json!({
                "title": title,
                "description": stdin_if_dash(description)?,
                "status": status,
                "priority": priority,
                "assignee": assignee,
                "parent": parent,
                "add_labels": add_label,
                "remove_labels": remove_label,
                "add_projects": add_project,
                "remove_projects": remove_project,
            })),
        ),
        Cmd::Issue(IssueCmd::Block { id, by }) => (
            "PUT",
            format!("/api/issues/{}/blocked-by/{}", seg(&id), seg(&by)),
            None,
        ),
        Cmd::Issue(IssueCmd::Unblock { id, by }) => (
            "DELETE",
            format!("/api/issues/{}/blocked-by/{}", seg(&id), seg(&by)),
            None,
        ),
        Cmd::Issue(IssueCmd::Delete { id }) => {
            ("DELETE", format!("/api/issues/{}", seg(&id)), None)
        }
        Cmd::Next {
            project,
            assignee,
            label,
            claim,
        } => {
            let path = format!(
                "/api/next?{}",
                query(&Filter {
                    project,
                    assignee,
                    label,
                    ..Default::default()
                })?
            );
            match claim {
                true => ("POST", path, Some(json!({ "actor": actor }))),
                false => get(path),
            }
        }
        Cmd::Labels => get("/api/labels".into()),
        Cmd::View(ViewCmd::List) => get("/api/views".into()),
        Cmd::View(ViewCmd::Save { name, filter }) => (
            "PUT",
            format!("/api/views/{}", seg(&name)),
            Some(serde_json::to_value(filter).map_err(|e| e.to_string())?),
        ),
        Cmd::View(ViewCmd::Delete { name }) => {
            ("DELETE", format!("/api/views/{}", seg(&name)), None)
        }
        Cmd::Serve { .. } | Cmd::Open | Cmd::Skill => unreachable!("handled in main"),
    })
}

fn stdin_if_dash(text: Option<String>) -> Result<Option<String>, String> {
    match text.as_deref() {
        Some("-") => {
            let mut s = String::new();
            io::stdin()
                .read_to_string(&mut s)
                .map_err(|e| e.to_string())?;
            Ok(Some(s))
        }
        _ => Ok(text),
    }
}

fn default_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".spots")
}

async fn serve(
    home: &Path,
    addr: SocketAddr,
    public_host: Option<String>,
    token: Option<String>,
) -> Result<(), Box<dyn Error>> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(home)?;
    let token = match token {
        Some(t) => t,
        None => token_from_file(home)?,
    };
    if token.is_empty() {
        return Err("access token is empty".into());
    }
    if !addr.ip().is_loopback() && token.len() < 32 {
        return Err("listening beyond loopback needs a token of at least 32 characters".into());
    }

    let (events, _) = tokio::sync::broadcast::channel(16);
    let state = Arc::new(server::AppState {
        token,
        public_host,
        db: Mutex::new(db::open(&home.join("spots.db"))?),
        events: events.clone(),
    });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("spots listening on http://{}", listener.local_addr()?);
    axum::serve(listener, server::router(state))
        .with_graceful_shutdown(async move {
            tokio::signal::ctrl_c().await.ok();
            let _ = events.send(server::Signal::Shutdown); // end open event streams
        })
        .await?;
    Ok(())
}

/// Reads <home>/token, creating it (mode 0600, 256 random bits) on first run.
fn token_from_file(home: &Path) -> io::Result<String> {
    let path = home.join("token");
    match fs::read_to_string(&path) {
        Ok(t) => Ok(t.trim().to_owned()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut bytes = [0u8; 32];
            getrandom::fill(&mut bytes).map_err(|e| io::Error::other(e.to_string()))?;
            let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
            fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?
                .write_all(token.as_bytes())?;
            Ok(token)
        }
        Err(e) => Err(e),
    }
}

fn open(home: &Path, url: &str, token: Option<String>) -> Result<(), Box<dyn Error>> {
    let token = match token {
        Some(t) => t,
        None => fs::read_to_string(home.join("token"))
            .map_err(|e| {
                format!(
                    "no token in {} ({e}); is `spots serve` running?",
                    home.display()
                )
            })?
            .trim()
            .to_owned(),
    };
    let url = url.trim_end_matches('/');
    let link = format!("{url}/auth?token={}", seg(&token));
    println!("opening {url}");
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let status = std::process::Command::new(opener).arg(&link).status()?;
    if !status.success() {
        return Err(format!("{opener} failed; sign in at {url} with the token instead").into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_file_is_created_once_and_private() {
        let home = std::env::temp_dir().join(format!("spots-test-{}", std::process::id()));
        fs::create_dir_all(&home).unwrap();
        let first = token_from_file(&home).unwrap();
        assert_eq!(first.len(), 64);
        assert_eq!(token_from_file(&home).unwrap(), first);
        let mode = fs::metadata(home.join("token")).unwrap().permissions();
        assert_eq!(
            std::os::unix::fs::PermissionsExt::mode(&mode) & 0o777,
            0o600
        );
        fs::remove_dir_all(&home).unwrap();
    }
}
