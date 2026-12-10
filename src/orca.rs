//! The Orca bridge.
//!
//! The bridge runs where Orca runs: inside `spots serve`, or as `spots bridge` on a laptop whose
//! Orca works for a Spots daemon elsewhere. It only shells out to `orca … --json` and talks to the
//! daemon's API:
//!
//! 1. It tells the daemon what it saw in Orca (`POST /api/orca/sync`).
//! 2. The daemon applies Orca's changes in one transaction and answers with what Orca needs:
//!    status pushes, worktrees to start, worktrees to open.
//! 3. The bridge runs those and reports back (`POST /api/orca/report`).
//!
//! The deciding is all daemon-side (`sync`, `report`, `start`), so it is the same code in both
//! setups and is tested without Orca.

use std::{
    process::Command,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    client::Client,
    db::{self, Detail, Error, Result, Summary},
};

/// Spots status → Orca workspace status. Backlog and canceled have no Orca column, so they aren't pushed.
const STATUS_MAP: [(&str, &str); 4] = [
    ("todo", "todo"),
    ("in_progress", "in-progress"),
    ("in_review", "in-review"),
    ("done", "completed"),
];

fn to_orca(status: &str) -> Option<&'static str> {
    STATUS_MAP.iter().find(|(s, _)| *s == status).map(|m| m.1)
}

fn from_orca(status: &str) -> Option<&'static str> {
    STATUS_MAP.iter().find(|(_, o)| *o == status).map(|m| m.0)
}

// ---------------------------------------------------------------- what travels between bridge and daemon

/// What the bridge saw in Orca.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Seen {
    /// Why Orca couldn't be read, if it couldn't. Nothing else is set then.
    pub error: Option<String>,
    /// Sent every few minutes rather than every poll.
    pub projects: Option<Vec<Project>>,
    pub agents: Option<Vec<Agent>>,
    #[serde(default)]
    pub worktrees: Vec<Worktree>,
    /// False when Orca cut the list short, so a missing worktree proves nothing.
    #[serde(default)]
    pub complete: bool,
    /// The daemon's Orca generation when the look began (see `OrcaLive::generation`).
    #[serde(default)]
    pub generation: u64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub color: Option<String>,
    pub icon: Option<String>,
}

/// An agent CLI Orca can launch, from `orca agent installed`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Agent {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub default: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Worktree {
    pub key: String,
    pub status: Option<String>,
    pub pr: Option<i64>,
    pub archived: bool,
}

/// What the daemon wants done in Orca.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    /// Show an issue's status on its worktree.
    Set { worktree: String, status: String },
    /// Create a worktree for an issue and launch an agent in it.
    Start {
        issue: String,
        project: String,
        name: String,
        agent: Option<String>,
        prompt: String,
    },
    /// Bring a worktree up in the Orca app.
    Activate { worktree: String },
}

/// What the bridge did with the actions.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Done {
    #[serde(default)]
    pub set: Vec<Set>,
    #[serde(default)]
    pub started: Vec<Started>,
    #[serde(default)]
    pub errors: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Set {
    pub worktree: String,
    pub status: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Started {
    pub issue: String,
    /// Orca's project id.
    pub project: String,
    pub worktree: String,
    pub status: Option<String>,
    pub agent: Option<String>,
}

// ---------------------------------------------------------------- daemon side

/// Applies what the bridge saw and returns the status pushes Orca needs.
/// It writes nothing when nothing changed, so an idle poll never wakes the boards.
pub fn sync(conn: &Connection, seen: &Seen) -> Result<Vec<Action>> {
    let tx = conn.unchecked_transaction()?;
    if let Some(projects) = &seen.projects {
        sync_projects(&tx, projects)?;
    }

    // Inbound: what changed in Orca since the last look or push.
    let links: Vec<(i64, String, Option<String>, Option<i64>)> = tx
        .prepare("select issue_id, worktree_key, orca_status, pr_number from orca_links where archived = 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for (issue, key, recorded, pr) in links {
        let link = "where issue_id = ?1 and worktree_key = ?2";
        let Some(wt) = seen.worktrees.iter().find(|w| w.key == key) else {
            if seen.complete {
                tx.execute(
                    &format!("update orca_links set archived = 1 {link}"),
                    params![issue, key],
                )?;
            }
            continue;
        };
        if wt.pr != pr {
            tx.execute(
                &format!("update orca_links set pr_number = ?3 {link}"),
                params![issue, key, wt.pr],
            )?;
        }
        if wt.archived {
            // The work is over in Orca; the issue's status is the person's call.
            // ponytail: archiving is one-way; relink if people un-archive in Orca.
            tx.execute(
                &format!("update orca_links set archived = 1 {link}"),
                params![issue, key],
            )?;
            continue;
        }
        if let Some(status) = &wt.status
            && recorded.as_ref() != Some(status)
        {
            tx.execute(
                &format!("update orca_links set orca_status = ?3 {link}"),
                params![issue, key, status],
            )?;
            // Someone moved it in Orca. Custom Orca statuses have no Spots meaning, so they're only recorded.
            if let Some(status) = from_orca(status) {
                db::set_status(&tx, issue, status)?;
            }
        }
    }

    // Outbound: live worktrees that don't show their issue's status yet. A custom status set in Orca is left alone.
    // ponytail: last change wins per link; cross-project issues with diverging worktree statuses take the latest.
    let mut actions = Vec::new();
    let mut stmt = tx.prepare(
        "select l.worktree_key, l.orca_status, i.status
         from orca_links l join issues i on i.id = l.issue_id where l.archived = 0",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, String>(2)?,
        ))
    })?;
    for row in rows {
        let (worktree, recorded, status) = row?;
        let custom = recorded.as_deref().is_some_and(|r| from_orca(r).is_none());
        if let Some(want) = to_orca(&status)
            && !custom
            && recorded.as_deref() != Some(want)
        {
            actions.push(Action::Set {
                worktree,
                status: want.into(),
            });
        }
    }
    drop(stmt);
    tx.commit()?;
    Ok(actions)
}

/// Orca's projects become Spots projects, keyed by Orca's id. Orca owns their name and colour;
/// projects that leave Orca are archived, never deleted, so their issues keep their ids.
fn sync_projects(tx: &Connection, projects: &[Project]) -> Result<()> {
    for p in projects {
        let known: bool = tx.query_row(
            "select exists (select 1 from projects where id = ?1)",
            [&p.id],
            |r| r.get(0),
        )?;
        if known {
            tx.execute(
                "update projects set name = ?2, color = ?3, icon_url = ?4, from_orca = 1, archived_at = null
                 where id = ?1 and (name is not ?2 or color is not ?3 or icon_url is not ?4
                                    or from_orca <> 1 or archived_at is not null)",
                params![p.id, p.name, p.color, p.icon],
            )?;
        } else {
            tx.execute(
                "insert into projects (id, key, name, color, icon_url, from_orca, created_at)
                 values (?1, ?2, ?3, ?4, ?5, 1, ?6)",
                params![
                    p.id,
                    free_key(tx, &p.name)?,
                    p.name,
                    p.color,
                    p.icon,
                    db::now()
                ],
            )?;
        }
    }
    let ids = serde_json::to_string(&projects.iter().map(|p| &p.id).collect::<Vec<_>>())
        .map_err(|e| Error::Invalid(e.to_string()))?;
    tx.execute(
        "update projects set archived_at = ?1
         where from_orca = 1 and archived_at is null and id not in (select value from json_each(?2))",
        params![db::now(), ids],
    )?;
    Ok(())
}

/// A key for a new Orca project: its name's first three letters or digits (SHO for "shop"),
/// then SHO2, SHO3… Keys that were ever used for issue ids are skipped too.
fn free_key(conn: &Connection, name: &str) -> Result<String> {
    let upper: String = name
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .collect::<String>()
        .to_ascii_uppercase();
    let letters = upper.trim_start_matches(|c: char| c.is_ascii_digit());
    let base = if letters.len() >= 2 {
        &letters[..letters.len().min(3)]
    } else {
        "PRJ"
    };
    for n in 1.. {
        let key = match n {
            1 => base.to_owned(),
            n => format!("{base}{n}"),
        };
        let taken: bool = conn.query_row(
            "select exists (select 1 from projects where key = ?1)
                 or exists (select 1 from counters where key = ?1)",
            [&key],
            |r| r.get(0),
        )?;
        if !taken && db::valid_key(&key).is_ok() {
            return Ok(key);
        }
    }
    unreachable!("some key is always free")
}

/// Records what the bridge did: pushed statuses, and new worktrees (their issues are now in progress).
pub fn report(conn: &Connection, done: &Done) -> Result<()> {
    let tx = conn.unchecked_transaction()?;
    for s in &done.set {
        tx.execute(
            "update orca_links set orca_status = ?2 where worktree_key = ?1 and orca_status is not ?2",
            params![s.worktree, s.status],
        )?;
    }
    for s in &done.started {
        // The issue may have been deleted while Orca was busy.
        let Ok(id) = db::issue_row(&tx, &s.issue) else {
            continue;
        };
        tx.execute(
            "insert or ignore into orca_links (issue_id, worktree_key, project_id, orca_status)
             values (?1, ?2, ?3, ?4)",
            params![id, s.worktree, s.project, s.status],
        )?;
        db::set_status(&tx, id, "in_progress")?;
        if let Some(agent) = &s.agent {
            tx.execute(
                "update issues set assignee = ?1 where id = ?2 and assignee is null",
                params![agent, id],
            )?;
        }
    }
    tx.commit()?;
    Ok(())
}

/// What `spots start` asks Orca for: a worktree with an agent in each of the issue's Orca projects
/// that doesn't have a live one yet.
pub fn start(conn: &Connection, id: &str, agent: Option<String>) -> Result<Vec<Action>> {
    let issue = db::show_issue(conn, id)?;
    let id = &issue.summary.id;
    let projects: Vec<String> = conn
        .prepare(
            "select p.id from issue_projects ip join projects p on p.id = ip.project_id
             where ip.issue_id = ?1 and p.from_orca = 1 and p.archived_at is null
               and not exists (select 1 from orca_links l
                               where l.issue_id = ?1 and l.project_id = p.id and l.archived = 0)
             order by p.key",
        )?
        .query_map([db::issue_row(conn, id)?], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    if projects.is_empty() {
        return db::invalid(if issue.worktrees.iter().any(|w| !w.archived) {
            format!("{id} already has a worktree in Orca; open it from the board")
        } else {
            format!(
                "{id} isn't in an Orca project; add one with `spots issue update {id} --add-project KEY`"
            )
        });
    }
    let name = worktree_name(id, &issue.summary.title);
    let prompt = brief(&issue);
    Ok(projects
        .into_iter()
        .map(|project| Action::Start {
            issue: id.clone(),
            project,
            name: name.clone(),
            agent: agent.clone(),
            prompt: prompt.clone(),
        })
        .collect())
}

/// The issue an Orca worktree is working on.
pub fn issue_for(conn: &Connection, worktree: &str) -> Result<Detail> {
    let id: Option<String> = conn
        .query_row(
            "select i.key || '-' || i.number from orca_links l join issues i on i.id = l.issue_id
             where l.worktree_key = ?1 order by l.archived limit 1",
            [worktree],
            |r| r.get(0),
        )
        .optional()?;
    match id {
        Some(id) => db::show_issue(conn, &id),
        None => Err(Error::NotFound(format!(
            "no Spots issue is linked to the Orca worktree {worktree}"
        ))),
    }
}

/// `sho-12-fix-checkout-rounding`: the issue id, then the title, kept short.
fn worktree_name(id: &str, title: &str) -> String {
    let mut slug = String::new();
    for c in title.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() >= 40 {
            break;
        }
    }
    let slug = slug.trim_end_matches('-');
    match slug {
        "" => id.to_ascii_lowercase(),
        slug => format!("{}-{slug}", id.to_ascii_lowercase()),
    }
}

/// The agent's first prompt: the issue, its context, and how to report back.
fn brief(d: &Detail) -> String {
    let id = &d.summary.id;
    let mut b = format!("{id}: {}\n", d.summary.title);
    if !d.description.trim().is_empty() {
        b += &format!("\n{}\n", d.description.trim());
    }
    let list = |b: &mut String, heading: &str, items: &[Summary]| {
        if !items.is_empty() {
            *b += &format!("\n{heading}:\n");
            for s in items {
                *b += &format!("- {} ({}): {}\n", s.id, s.status, s.title);
            }
        }
    };
    list(&mut b, "Sub-issues", &d.children);
    list(&mut b, "Blocked by", &d.blocked_by);
    b += &format!(
        "\nThis is Spots issue {id}. `spots skill` explains how to work with Spots. \
         Split big work into sub-issues (`spots issue create \"Title\" --parent {id}`), \
         and when you're done run `spots issue update {id} --status in_review`.\n"
    );
    b
}

// ---------------------------------------------------------------- bridge side

/// Orca's CLI. Its `--json` output is the contract; unknown fields are ignored.
pub struct Orca {
    pub bin: String,
}

impl Orca {
    /// Runs one `orca … --json` command and returns its `result`.
    fn run(&self, args: &[&str]) -> std::result::Result<Value, String> {
        let out = Command::new(&self.bin)
            .args(args)
            .arg("--json")
            .output()
            .map_err(|e| {
                format!(
                    "can't run `{}` ({e}); install Orca here (or set SPOTS_ORCA_BIN), \
                     or run `spots bridge` where Orca runs",
                    self.bin
                )
            })?;
        let what = args.iter().take(2).copied().collect::<Vec<_>>().join(" ");
        let mut v: Value = serde_json::from_slice(&out.stdout).map_err(|_| {
            format!(
                "`orca {what}` failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )
        })?;
        if v["ok"] == true {
            Ok(v["result"].take())
        } else {
            Err(v["error"]["message"]
                .as_str()
                .map_or_else(|| format!("`orca {what}` failed"), str::to_owned))
        }
    }

    /// False when there is no `orca` to run here, as opposed to Orca failing.
    fn installed(&self) -> bool {
        !matches!(Command::new(&self.bin).arg("--version").output(),
                  Err(e) if e.kind() == std::io::ErrorKind::NotFound)
    }

    fn look(&self, full: bool) -> std::result::Result<Seen, String> {
        // Orca returns 200 worktrees unless asked for more, and says when it cut the list.
        let list = self.run(&["worktree", "list", "--limit", "100000"])?;
        let worktrees = list["worktrees"]
            .as_array()
            .map(|a| a.iter().filter_map(worktree).collect())
            .unwrap_or_default();
        let (projects, agents) = match full {
            true => {
                let projects = self.run(&["project", "list"])?;
                let agents = self.run(&["agent", "installed"])?;
                (
                    Some(each(&projects["projects"], project)),
                    Some(each(&agents["agents"], |a| {
                        serde_json::from_value(a.clone()).ok()
                    })),
                )
            }
            false => (None, None),
        };
        Ok(Seen {
            projects,
            agents,
            worktrees,
            complete: list["truncated"] == false,
            ..Seen::default()
        })
    }

    /// The `identity.key` of the worktree containing the current directory.
    pub fn current(&self) -> std::result::Result<String, String> {
        let r = self.run(&["worktree", "current"])?;
        r["worktree"]["identity"]["key"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| "Orca didn't say which worktree this is".into())
    }
}

fn each<T>(v: &Value, f: impl Fn(&Value) -> Option<T>) -> Vec<T> {
    v.as_array()
        .map(|a| a.iter().filter_map(f).collect())
        .unwrap_or_default()
}

fn worktree(v: &Value) -> Option<Worktree> {
    Some(Worktree {
        key: v["identity"]["key"].as_str()?.to_owned(),
        status: v["workspaceStatus"].as_str().map(str::to_owned),
        // A bare number or an object with one, depending on the Orca version.
        pr: v["linkedPR"]
            .as_i64()
            .or_else(|| v["linkedPR"]["number"].as_i64()),
        archived: v["isArchived"] == true,
    })
}

/// Orca's `DEFAULT_REPO_BADGE_COLOR` (src/shared/repository/appearance/repo-badge-color.ts).
const ORCA_DEFAULT_COLOR: &str = "#737373";

fn project(v: &Value) -> Option<Project> {
    let id = v["id"].as_str()?;
    let name = v["displayName"]
        .as_str()
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(id);
    // The board puts these in CSS and img tags, so only plain hex colours and https icons get through.
    // Orca gives every project the same neutral grey until someone picks a colour; Spots' own
    // per-project colours tell those apart better.
    let color = v["badgeColor"].as_str().filter(|c| {
        c.len() <= 9
            && !c.eq_ignore_ascii_case(ORCA_DEFAULT_COLOR)
            && c.strip_prefix('#')
                .is_some_and(|h| h.chars().all(|c| c.is_ascii_hexdigit()))
    });
    let icon = v["repoIcon"]["src"]
        .as_str()
        .filter(|s| s.starts_with("https://"));
    Some(Project {
        id: id.to_owned(),
        name: name.to_owned(),
        color: color.map(str::to_owned),
        icon: icon.map(str::to_owned),
    })
}

/// One round trip: look at Orca, sync, do what the daemon asks, report.
/// An Orca error is still reported to the daemon (the board shows it) and returned.
pub fn tick(api: &Client, orca: &Orca, full: bool) -> std::result::Result<(), String> {
    // Another round (`spots project sync`, a second bridge) may write while this one looks at Orca.
    // The daemon then turns this look away as stale, and it looks again.
    let mut answer = Value::Null;
    for attempt in 0..8 {
        thread::sleep(Duration::from_millis(50 * attempt)); // give the other round room to finish
        let generation = api.call("GET", "/api/orca", None)?["generation"]
            .as_u64()
            .unwrap_or_default();
        let mut seen = match orca.look(full) {
            Ok(seen) => seen,
            // No Orca on this machine at all (a server, say): stay quiet, so that a `spots bridge`
            // where Orca does run speaks for it instead of this bridge reporting it broken.
            Err(e) if !orca.installed() => return Err(e),
            Err(e) => Seen {
                error: Some(e),
                ..Seen::default()
            },
        };
        seen.generation = generation;
        answer = api.call("POST", "/api/orca/sync", Some(&json(&seen)))?;
        if let Some(e) = seen.error {
            return Err(e);
        }
        if answer["stale"] != true {
            break;
        }
    }
    if answer["stale"] == true {
        return Err("Orca's worktrees kept changing while Spots read them; try again".into());
    }
    let actions: Vec<Action> =
        serde_json::from_value(answer["actions"].clone()).map_err(|e| e.to_string())?;
    if actions.is_empty() {
        return Ok(());
    }
    let mut done = Done::default();
    for action in actions {
        match action {
            Action::Set { worktree, status } => {
                let target = format!("identity:{worktree}");
                match orca.run(&[
                    "worktree",
                    "set",
                    "--worktree",
                    &target,
                    "--workspace-status",
                    &status,
                ]) {
                    Ok(_) => done.set.push(Set { worktree, status }),
                    Err(e) => done
                        .errors
                        .push(format!("couldn't set {worktree} to {status}: {e}")),
                }
            }
            Action::Start {
                issue,
                project,
                name,
                agent,
                prompt,
            } => {
                let comment = format!("spots {issue} {}/?issue={issue}", api.base());
                let mut args = vec![
                    "worktree",
                    "create",
                    "--project",
                    &project,
                    "--name",
                    &name,
                    "--prompt",
                    &prompt,
                    "--comment",
                    &comment,
                ];
                if let Some(agent) = &agent {
                    args.extend(["--agent", agent]);
                }
                match orca.run(&args).and_then(|r| {
                    let wt = &r["worktree"];
                    let key = wt["identity"]["key"]
                        .as_str()
                        .ok_or("Orca didn't return a worktree key")?;
                    Ok((
                        key.to_owned(),
                        wt["workspaceStatus"].as_str().map(str::to_owned),
                    ))
                }) {
                    Ok((worktree, status)) => done.started.push(Started {
                        issue,
                        project,
                        worktree,
                        status,
                        agent,
                    }),
                    Err(e) => done
                        .errors
                        .push(format!("{issue}: Orca couldn't start it: {e}")),
                }
            }
            Action::Activate { worktree } => {
                let target = format!("identity:{worktree}");
                if let Err(e) = orca.run(&["worktree", "activate", "--worktree", &target]) {
                    done.errors
                        .push(format!("couldn't open {worktree} in Orca: {e}"));
                }
            }
        }
    }
    api.call("POST", "/api/orca/report", Some(&json(&done)))?;
    Ok(())
}

fn json(v: &impl Serialize) -> Value {
    serde_json::to_value(v).unwrap_or_default()
}

// ponytail: polls every 10 s, plus a nudge on every write; Orca plugin events can replace polling (PLAN §10).
const POLL: Duration = Duration::from_secs(10);
const FULL_EVERY: Duration = Duration::from_secs(300);

/// The bridge loop. Projects and agents are read at start and every five minutes; worktrees every poll,
/// and right after any change in Spots so status pushes and starts feel immediate.
pub fn run(api: Client, orca: Orca) {
    let (nudge, nudges) = mpsc::channel();
    let events = api.clone();
    thread::spawn(move || {
        loop {
            let _ = events.listen(&mut || {
                let _ = nudge.send(());
            });
            thread::sleep(POLL);
        }
    });
    let mut full_at: Option<Instant> = None;
    let mut trouble: Option<String> = None;
    loop {
        let full = full_at.is_none_or(|t| t.elapsed() >= FULL_EVERY);
        match tick(&api, &orca, full) {
            Ok(()) => {
                if full {
                    full_at = Some(Instant::now());
                }
                if trouble.take().is_some() {
                    eprintln!("spots bridge: Orca is reachable again");
                }
            }
            // Say it once, not every poll.
            Err(e) if trouble.as_ref() != Some(&e) => {
                eprintln!("spots bridge: {e}");
                trouble = Some(e);
            }
            Err(_) => {}
        }
        let _ = nudges.recv_timeout(POLL);
        thread::sleep(Duration::from_millis(150)); // let a burst of writes land
        while nudges.try_recv().is_ok() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{NewIssue, Patch};

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        db::migrate(&conn).unwrap();
        conn
    }

    fn orca_project(id: &str, name: &str) -> Project {
        Project {
            id: id.into(),
            name: name.into(),
            color: Some("#123456".into()),
            icon: None,
        }
    }

    fn wt(key: &str, status: &str) -> Worktree {
        Worktree {
            key: key.into(),
            status: Some(status.into()),
            pr: None,
            archived: false,
        }
    }

    /// A synced Orca project "shop" (SHO) with SHO-1 started in worktree `wt-1` (Orca: in-progress).
    fn started() -> Connection {
        let conn = mem();
        let projects = Some(vec![orca_project("github:me/shop", "shop")]);
        sync(
            &conn,
            &Seen {
                projects,
                ..Default::default()
            },
        )
        .unwrap();
        db::create_issue(
            &conn,
            NewIssue {
                title: "Fix checkout".into(),
                projects: vec!["SHO".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let actions = start(&conn, "SHO-1", Some("claude".into())).unwrap();
        let [Action::Start { issue, project, .. }] = &actions[..] else {
            panic!("one start");
        };
        let started = Started {
            issue: issue.clone(),
            project: project.clone(),
            worktree: "wt-1".into(),
            status: Some("in-progress".into()),
            agent: Some("claude".into()),
        };
        report(
            &conn,
            &Done {
                started: vec![started],
                ..Default::default()
            },
        )
        .unwrap();
        conn
    }

    fn seen(worktrees: Vec<Worktree>) -> Seen {
        Seen {
            worktrees,
            complete: true,
            ..Default::default()
        }
    }

    fn status(conn: &Connection) -> String {
        db::show_issue(conn, "SHO-1").unwrap().summary.status
    }

    #[test]
    fn projects_sync_by_orca_id_and_archive_when_gone() {
        let conn = mem();
        db::create_project(&conn, "Shopping", "SHO").unwrap();
        let both = vec![
            orca_project("github:me/shop", "shop"),
            orca_project("github:me/spots", "spots"),
        ];
        sync(
            &conn,
            &Seen {
                projects: Some(both),
                ..Default::default()
            },
        )
        .unwrap();
        let keys = |conn: &Connection| {
            db::projects(conn)
                .unwrap()
                .into_iter()
                .map(|p| p.key)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            keys(&conn),
            ["SHO", "SHO2", "SPO"],
            "SHO was taken by a local project"
        );

        let one = vec![orca_project("github:me/spots", "Spots app")];
        sync(
            &conn,
            &Seen {
                projects: Some(one),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(
            keys(&conn),
            ["SHO", "SPO"],
            "shop left Orca: archived; local SHO untouched"
        );
        let spots = db::projects(&conn).unwrap().pop().unwrap();
        assert_eq!(
            (spots.name.as_str(), spots.color.as_deref()),
            ("Spots app", Some("#123456"))
        );
    }

    #[test]
    fn an_idle_sync_writes_nothing() {
        let conn = started();
        let look = || seen(vec![wt("wt-1", "in-progress")]);
        let projects = Some(vec![orca_project("github:me/shop", "shop")]);
        sync(&conn, &Seen { projects, ..look() }).unwrap();
        let before = conn.total_changes();
        assert!(sync(&conn, &look()).unwrap().is_empty());
        let projects = Some(vec![orca_project("github:me/shop", "shop")]);
        sync(&conn, &Seen { projects, ..look() }).unwrap();
        assert_eq!(conn.total_changes(), before);
    }

    #[test]
    fn starting_links_the_worktree_and_hands_the_issue_to_the_agent() {
        let conn = started();
        let issue = db::show_issue(&conn, "SHO-1").unwrap();
        assert_eq!(issue.summary.status, "in_progress");
        assert_eq!(issue.summary.assignee.as_deref(), Some("claude"));
        assert_eq!(issue.summary.orca.as_deref(), Some("live"));
        let refused = |id| start(&conn, id, None).unwrap_err().to_string();
        assert!(refused("SHO-1").contains("already has a worktree"));
        db::create_issue(
            &conn,
            NewIssue {
                title: "Local".into(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(refused("SPOT-1").contains("isn't in an Orca project"));
    }

    #[test]
    fn status_flows_both_ways_without_looping() {
        let conn = started();
        // Spots → Orca: one push, recorded once reported, then quiet.
        db::update_issue(
            &conn,
            "SHO-1",
            Patch {
                status: Some("in_review".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let actions = sync(&conn, &seen(vec![wt("wt-1", "in-progress")])).unwrap();
        assert!(matches!(&actions[..], [Action::Set { status, .. }] if status == "in-review"));
        let set = vec![Set {
            worktree: "wt-1".into(),
            status: "in-review".into(),
        }];
        report(
            &conn,
            &Done {
                set,
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            sync(&conn, &seen(vec![wt("wt-1", "in-review")]))
                .unwrap()
                .is_empty()
        );

        // Orca → Spots: someone marks it completed in Orca.
        assert!(
            sync(&conn, &seen(vec![wt("wt-1", "completed")]))
                .unwrap()
                .is_empty()
        );
        assert_eq!(status(&conn), "done");

        // A custom Orca status is recorded but changes nothing, and Spots doesn't fight it.
        assert!(
            sync(&conn, &seen(vec![wt("wt-1", "blocked-on-design")]))
                .unwrap()
                .is_empty()
        );
        assert_eq!(status(&conn), "done");
        db::update_issue(
            &conn,
            "SHO-1",
            Patch {
                status: Some("in_progress".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(
            sync(&conn, &seen(vec![wt("wt-1", "blocked-on-design")]))
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn prs_and_archiving_follow_orca_but_a_cut_list_proves_nothing() {
        let conn = started();
        let mut w = wt("wt-1", "in-progress");
        w.pr = Some(42);
        sync(&conn, &seen(vec![w])).unwrap();
        assert_eq!(db::show_issue(&conn, "SHO-1").unwrap().summary.pr, Some(42));

        sync(
            &conn,
            &Seen {
                complete: false,
                ..seen(vec![])
            },
        )
        .unwrap();
        assert_eq!(
            db::show_issue(&conn, "SHO-1")
                .unwrap()
                .summary
                .orca
                .as_deref(),
            Some("live")
        );
        sync(&conn, &seen(vec![])).unwrap();
        let issue = db::show_issue(&conn, "SHO-1").unwrap();
        assert_eq!(issue.summary.orca.as_deref(), Some("archived"));
        assert_eq!(
            issue.summary.status, "in_progress",
            "archiving doesn't change the status"
        );
    }

    #[test]
    fn orca_json_is_read_leniently() {
        let w = worktree(&serde_json::json!({
            "identity": { "key": "wt2:local:1" }, "workspaceStatus": "in-review",
            "linkedPR": { "number": 7, "state": "OPEN" }, "isArchived": false, "somethingNew": 1
        }))
        .unwrap();
        assert_eq!((w.pr, w.status.as_deref()), (Some(7), Some("in-review")));
        assert_eq!(
            worktree(&serde_json::json!({ "identity": { "key": "k" }, "linkedPR": 9 }))
                .unwrap()
                .pr,
            Some(9)
        );
        assert!(worktree(&serde_json::json!({ "id": "legacy row without identity" })).is_none());

        let p = project(&serde_json::json!({
            "id": "github:me/x", "displayName": " ", "badgeColor": "red;background:url(//x)",
            "repoIcon": { "src": "http://insecure/icon.png" }
        }))
        .unwrap();
        assert_eq!(
            (p.name.as_str(), p.color, p.icon),
            ("github:me/x", None, None)
        );
        let colour = |c: &str| {
            project(&serde_json::json!({ "id": "x", "badgeColor": c }))
                .unwrap()
                .color
        };
        assert_eq!(colour("#737373"), None, "Orca's untouched default grey");
        assert_eq!(colour("#22C55E").as_deref(), Some("#22C55E"));
    }

    #[test]
    fn worktree_names_and_briefs() {
        assert_eq!(
            worktree_name("SHO-12", "Fix: checkout rounding!"),
            "sho-12-fix-checkout-rounding"
        );
        assert_eq!(worktree_name("SHO-12", "¿?"), "sho-12");
        let conn = started();
        let b = brief(&db::show_issue(&conn, "SHO-1").unwrap());
        assert!(b.starts_with("SHO-1: Fix checkout\n"));
        assert!(b.contains("spots issue update SHO-1 --status in_review"));
    }
}
