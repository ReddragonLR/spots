mod client;
mod db;
mod mcp;
mod orca;
mod output;
mod server;
mod service;

use std::{
    error::Error,
    fs, io,
    io::{Read, Write},
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    pin::pin,
    process::ExitCode,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use clap::{Args, Parser, Subcommand};
use serde_json::{Value, json};
use tokio::signal::unix::{SignalKind, signal};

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
    /// Orca's CLI, for the bridge, `start`, `current` and `project sync`
    #[arg(long, env = "SPOTS_ORCA_BIN", default_value = "orca", global = true)]
    orca_bin: String,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the Spots daemon in the foreground
    Serve(ServeArgs),
    /// Run the daemon in the background, now and at every login (launchd on macOS, systemd on Linux)
    #[command(subcommand)]
    Service(ServiceCmd),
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
    /// Start an issue in Orca: a new worktree with an agent working on it
    Start {
        id: String,
        /// Agent id from `orca agent installed` [default: Orca's default agent]
        #[arg(long)]
        agent: Option<String>,
    },
    /// The issue for the Orca worktree you are in
    Current,
    /// Connect the Orca on this machine to a Spots daemon elsewhere (SPOTS_URL).
    /// Not needed when `spots serve` runs on the same machine as Orca
    Bridge,
    /// Print the guide for agents working with Spots
    Skill,
    /// Serve Spots's tools to Claude Code, Claude Desktop and other MCP clients, over stdio
    Mcp,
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
    /// Bring in Orca's projects now (the daemon also does this every 5 minutes)
    Sync,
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

#[derive(Args)]
struct ServeArgs {
    #[arg(long, env = "SPOTS_PORT", default_value_t = 7777)]
    port: u16,
    /// Address to listen on. Anything but loopback needs TLS in front of it
    #[arg(long, env = "SPOTS_BIND", default_value = "127.0.0.1")]
    bind: IpAddr,
    /// Hostname to accept besides localhost, e.g. spots.example.com
    #[arg(long, env = "SPOTS_PUBLIC_HOST")]
    public_host: Option<String>,
}

#[derive(Subcommand)]
enum ServiceCmd {
    /// Install the background daemon (or reinstall it with new flags) and start it
    Install(ServeArgs),
    /// Stop the background daemon and remove it; your data stays
    Uninstall,
    /// Whether the background daemon is installed and answering
    Status,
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
    let orca = orca::Orca { bin: cli.orca_bin };
    let result = match cli.cmd {
        Cmd::Serve(args) => tokio::runtime::Runtime::new()
            .map_err(Into::into)
            .and_then(|rt| {
                rt.block_on(serve(
                    &home,
                    SocketAddr::new(args.bind, args.port),
                    args.public_host,
                    cli.token,
                    orca,
                ))
            }),
        Cmd::Service(cmd) => service_command(cmd, &home, &cli.url, &orca)
            .map(|v| println!("{}", output::render(&v, cli.json)))
            .map_err(Into::into),
        Cmd::Open => open(&home, &cli.url, cli.token),
        Cmd::Skill => {
            print!("{SKILL}");
            Ok(())
        }
        Cmd::Mcp => mcp::serve(|argv| {
            let call = Cli::try_parse_from(argv).map_err(|e| {
                let e = e.to_string();
                e.lines()
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches("error: ")
                    .to_owned()
            })?;
            let api = Client::new(&cli.url, cli.token.clone(), &home)?;
            client_command(call.cmd, &api, &orca, &cli.actor)
        })
        .map_err(Into::into),
        Cmd::Bridge => Client::new(&cli.url, cli.token, &home)
            .map(|api| {
                eprintln!(
                    "spots bridge: connecting this machine's Orca to {}",
                    cli.url
                );
                orca::run(api, orca);
            })
            .map_err(Into::into),
        cmd => Client::new(&cli.url, cli.token, &home)
            .and_then(|api| client_command(cmd, &api, &orca, &cli.actor))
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

/// Commands that talk to the daemon. Most are one API call; the Orca ones also run `orca` here.
fn client_command(cmd: Cmd, api: &Client, orca: &orca::Orca, actor: &str) -> Result<Value, String> {
    match cmd {
        Cmd::Start { id, agent } => start(api, &id, agent),
        Cmd::Current => api.call(
            "GET",
            &format!("/api/worktrees/{}", seg(&orca.current()?)),
            None,
        ),
        Cmd::Project(ProjectCmd::Sync) => {
            orca::tick(api, orca, true)?;
            api.call("GET", "/api/projects", None)
        }
        cmd => {
            let (method, path, body) = call(cmd, actor)?;
            api.call(method, &path, body.as_ref())
        }
    }
}

/// Queues the start, then waits for the bridge and Orca to create the worktree.
fn start(api: &Client, id: &str, agent: Option<String>) -> Result<Value, String> {
    let path = format!("/api/issues/{}", seg(id));
    let live = |issue: &Value| {
        issue["worktrees"]
            .as_array()
            .map_or(0, |w| w.iter().filter(|w| w["archived"] == false).count())
    };
    let before = live(&api.call("GET", &path, None)?);
    let queued = api.call(
        "POST",
        &format!("{path}/start"),
        Some(&json!({ "agent": agent })),
    )?;
    let id = queued["queued"].as_str().unwrap_or(id).to_owned();
    // Orca checks out a branch and runs setup hooks before it launches the agent, which can take a while.
    let deadline = Instant::now() + Duration::from_secs(180);
    loop {
        std::thread::sleep(Duration::from_millis(400));
        let issue = api.call("GET", &path, None)?;
        if live(&issue) > before {
            return Ok(issue);
        }
        if let Some(failure) = api.call("GET", "/api/orca", None)?["failure"].as_str()
            && failure.starts_with(&format!("{id}:"))
        {
            return Err(failure.to_owned());
        }
        if Instant::now() > deadline {
            return Err(format!(
                "Orca hasn't created the worktree for {id} yet; it will show on the board when it does"
            ));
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
        Cmd::Serve(_)
        | Cmd::Service(_)
        | Cmd::Open
        | Cmd::Skill
        | Cmd::Bridge
        | Cmd::Mcp
        | Cmd::Start { .. }
        | Cmd::Current
        | Cmd::Project(ProjectCmd::Sync) => unreachable!("handled in main"),
    })
}

fn service_command(
    cmd: ServiceCmd,
    home: &Path,
    url: &str,
    orca: &orca::Orca,
) -> Result<Value, String> {
    let absolute = |p: &Path| {
        std::env::current_dir()
            .map(|cwd| cwd.join(p))
            .map_err(|e| e.to_string())
    };
    let home = absolute(home)?;
    match cmd {
        ServiceCmd::Install(args) => {
            let mut flags = vec![
                "serve".into(),
                "--port".into(),
                args.port.to_string(),
                "--bind".into(),
                args.bind.to_string(),
            ];
            flags.extend(args.public_host.map(|h| format!("--public-host={h}")));
            let mut env = vec![("SPOTS_HOME".to_owned(), home.display().to_string())];
            // The service starts with a bare PATH; keep this shell's so the bridge finds `orca`.
            env.extend(std::env::var("PATH").ok().map(|p| ("PATH".to_owned(), p)));
            if orca.bin != "orca" {
                let bin = match orca.bin.contains('/') {
                    true => absolute(Path::new(&orca.bin))?.display().to_string(),
                    false => orca.bin.clone(),
                };
                env.push(("SPOTS_ORCA_BIN".into(), bin));
            }
            let daemon = service::Daemon {
                exe: std::env::current_exe().map_err(|e| e.to_string())?,
                args: flags,
                env,
                home,
            };
            let addr = SocketAddr::new(reachable(args.bind), args.port);
            service::install(&daemon, &format!("http://{addr}"))
        }
        ServiceCmd::Uninstall => service::uninstall(),
        ServiceCmd::Status => Ok(service::status(url, &home)),
    }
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

/// Where to reach a daemon listening on `ip`: loopback when it listens everywhere.
fn reachable(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V4(ip) if ip.is_unspecified() => Ipv4Addr::LOCALHOST.into(),
        IpAddr::V6(ip) if ip.is_unspecified() => Ipv6Addr::LOCALHOST.into(),
        ip => ip,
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
    orca: orca::Orca,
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
        events,
        stopping: Default::default(),
        orca: Mutex::default(),
    });
    // Ctrl-C in a terminal; SIGTERM from `docker stop`, launchd and systemd. Registered before
    // anyone is told the daemon is up, so a stop right after startup still shuts down cleanly.
    let mut interrupt = signal(SignalKind::interrupt())?;
    let mut terminate = signal(SignalKind::terminate())?;
    let listener = tokio::net::TcpListener::bind(addr).await?;
    let local = listener.local_addr()?;
    println!("spots listening on http://{local}");

    // The built-in Orca bridge talks to this daemon like any client. Without Orca it says so once and idles.
    let api = Client::new(
        &format!(
            "http://{}",
            SocketAddr::new(reachable(local.ip()), local.port())
        ),
        Some(state.token.clone()),
        home,
    )?;
    std::thread::spawn(move || orca::run(api, orca));

    let stopping = state.clone();
    axum::serve(listener, server::router(state))
        .with_graceful_shutdown(async move {
            futures_util::future::select(pin!(interrupt.recv()), pin!(terminate.recv())).await;
            stopping.shut_down();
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
