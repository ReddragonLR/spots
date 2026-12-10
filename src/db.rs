//! Storage and the tracker's rules: identifiers, readiness, loops, filters.
//! Callers hold the daemon's single connection lock, so every function here is atomic.

use std::{
    fmt,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{
    Connection, OptionalExtension, ToSql, params, params_from_iter, types::Value as Sql,
};
use serde::{Deserialize, Serialize};

/// Applied in order; `PRAGMA user_version` records how many have run.
const MIGRATIONS: &[&str] = &[include_str!("../migrations/0001_init.sql")];

const STATUSES: [&str; 6] = [
    "backlog",
    "todo",
    "in_progress",
    "in_review",
    "done",
    "canceled",
];
const ACTIVE: &[&str] = &["backlog", "todo", "in_progress", "in_review"];
/// Index is the stored value: 0 none, 1 urgent … 4 low (Linear's convention).
const PRIORITIES: [&str; 5] = ["none", "urgent", "high", "medium", "low"];
/// Identifier key for issues with no project, or several.
const CROSS_KEY: &str = "SPOT";
const LABEL_COLORS: [&str; 8] = [
    "#8fb8c9", "#5fb3b3", "#c678dd", "#e06c75", "#61afef", "#98c379", "#d19a66", "#9aa5b1",
];

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let conn = Connection::open(path)?;
    conn.execute_batch(
        "pragma journal_mode = wal; pragma foreign_keys = on; pragma busy_timeout = 5000;",
    )?;
    migrate(&conn)?;
    Ok(conn)
}

pub fn migrate(conn: &Connection) -> rusqlite::Result<()> {
    let done: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    for (i, sql) in MIGRATIONS.iter().enumerate().skip(done as usize) {
        let tx = conn.unchecked_transaction()?;
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", (i + 1) as i64)?;
        tx.commit()?;
    }
    Ok(())
}

#[derive(Debug)]
pub enum Error {
    NotFound(String),
    Invalid(String),
    /// Something outside Spots isn't there yet, e.g. no Orca bridge is connected.
    Unavailable(String),
    Db(rusqlite::Error),
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Db(e)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::NotFound(m) | Error::Invalid(m) | Error::Unavailable(m) => f.write_str(m),
            Error::Db(e) => write!(f, "database error: {e}"),
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid<T>(msg: impl Into<String>) -> Result<T> {
    Err(Error::Invalid(msg.into()))
}

#[derive(Debug, Serialize)]
pub struct Project {
    pub key: String,
    pub name: String,
    pub id: String,
    /// Issues linked to it that aren't done or canceled.
    pub open: i64,
    /// Orca's badge colour, for projects synced from Orca.
    pub color: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct Label {
    pub name: String,
    pub color: String,
    pub issues: i64,
}

/// One issue as a list row.
#[derive(Debug, Serialize)]
pub struct Summary {
    pub id: String,
    pub title: String,
    pub status: String,
    pub priority: &'static str,
    pub assignee: Option<String>,
    pub projects: Vec<String>,
    pub labels: Vec<String>,
    pub parent: Option<String>,
    /// Has a blocker that isn't done or canceled.
    pub blocked: bool,
    /// `live` while an Orca worktree is working on it, `archived` once they are all archived.
    pub orca: Option<String>,
    /// The pull request Orca linked to its worktree.
    pub pr: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub summary: Summary,
    pub description: String,
    pub created_by: Option<String>,
    pub created_at: String,
    pub updated_at: String,
    pub completed_at: Option<String>,
    pub children: Vec<Summary>,
    pub blocked_by: Vec<Summary>,
    pub blocking: Vec<Summary>,
    pub worktrees: Vec<Worktree>,
}

/// An Orca worktree started for an issue.
#[derive(Debug, Serialize)]
pub struct Worktree {
    /// Orca's `identity.key`.
    pub worktree: String,
    /// The project's key, or Orca's project id if Spots no longer has the project.
    pub project: String,
    /// Orca's workspace status, as last pushed or seen.
    pub status: Option<String>,
    pub pr: Option<i64>,
    pub archived: bool,
}

#[derive(Debug, Serialize)]
pub struct View {
    pub name: String,
    pub filter: Filter,
}

/// The one filter shape: CLI flags, API query parameters and saved views all use it.
#[derive(Debug, Default, Clone, Serialize, Deserialize, clap::Args)]
pub struct Filter {
    /// Comma-separated statuses, or `all` [default: all but done and canceled]
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    /// Project key; also matches cross-project issues linked to it
    #[arg(short, long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Assignee, or `none` for unassigned
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// none, urgent, high, medium or low
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    /// Search titles and descriptions (each word matches as a prefix)
    #[arg(short, long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Only sub-issues of this issue
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<String>,
    /// Only issues ready to start: todo, unblocked, no open sub-issues (ignores --status)
    #[arg(long)]
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ready: bool,
    /// Start from a saved view; other flags override it
    #[arg(long)]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct NewIssue {
    pub title: String,
    #[serde(default)]
    pub description: String,
    /// Project keys. One gives `KEY-n`; none or several give `SPOT-n`.
    #[serde(default)]
    pub projects: Vec<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    pub assignee: Option<String>,
    #[serde(default)]
    pub labels: Vec<String>,
    pub parent: Option<String>,
    pub created_by: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Patch {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<String>,
    pub priority: Option<String>,
    /// `none` unassigns.
    pub assignee: Option<String>,
    /// `none` makes it top-level.
    pub parent: Option<String>,
    #[serde(default)]
    pub add_labels: Vec<String>,
    #[serde(default)]
    pub remove_labels: Vec<String>,
    #[serde(default)]
    pub add_projects: Vec<String>,
    #[serde(default)]
    pub remove_projects: Vec<String>,
    /// Board drag-and-drop: the issues it now sits between (either may be absent).
    pub after: Option<String>,
    pub before: Option<String>,
}

pub(crate) fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

fn status(s: &str) -> Result<&'static str> {
    STATUSES
        .into_iter()
        .find(|v| *v == s)
        .ok_or_else(|| Error::Invalid(format!("unknown status `{s}`; use {}", STATUSES.join(", "))))
}

fn priority(s: &str) -> Result<i64> {
    PRIORITIES
        .iter()
        .position(|v| *v == s)
        .map(|i| i as i64)
        .ok_or_else(|| {
            Error::Invalid(format!(
                "unknown priority `{s}`; use {}",
                PRIORITIES.join(", ")
            ))
        })
}

/// Trimmed text, with "" and `none` meaning no value.
fn unless_none(s: &str) -> Option<String> {
    let s = s.trim();
    (!s.is_empty() && s != "none").then(|| s.to_owned())
}

fn parse_id(id: &str) -> Result<(String, i64)> {
    id.trim()
        .rsplit_once('-')
        .and_then(|(k, n)| Some((k.to_ascii_uppercase(), n.parse().ok()?)))
        .ok_or_else(|| Error::Invalid(format!("`{id}` is not an issue id like SHO-12")))
}

pub(crate) fn issue_row(conn: &Connection, id: &str) -> Result<i64> {
    let (key, number) = parse_id(id)?;
    conn.query_row(
        "select id from issues where key = ?1 and number = ?2",
        params![key, number],
        |r| r.get(0),
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("no issue {id}")))
}

/// (id, key) of an active project.
fn project_row(conn: &Connection, key: &str) -> Result<(String, String)> {
    conn.query_row(
        "select id, key from projects where key = upper(?1) and archived_at is null",
        [key.trim()],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )
    .optional()?
    .ok_or_else(|| Error::NotFound(format!("no project {key}")))
}

// ---------------------------------------------------------------- projects

const PROJECT_SELECT: &str = "select p.key, p.name, p.id,
  (select count(*) from issue_projects ip join issues i on i.id = ip.issue_id
   where ip.project_id = p.id and i.status not in ('done', 'canceled')),
  p.color
from projects p where p.archived_at is null";

fn project_from(r: &rusqlite::Row) -> rusqlite::Result<Project> {
    Ok(Project {
        key: r.get(0)?,
        name: r.get(1)?,
        id: r.get(2)?,
        open: r.get(3)?,
        color: r.get(4)?,
    })
}

pub fn projects(conn: &Connection) -> Result<Vec<Project>> {
    let mut stmt = conn.prepare(&format!("{PROJECT_SELECT} order by p.key"))?;
    let rows = stmt.query_map([], project_from)?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn project(conn: &Connection, key: &str) -> Result<Project> {
    Ok(conn.query_row(
        &format!("{PROJECT_SELECT} and p.key = ?1"),
        [key],
        project_from,
    )?)
}

pub(crate) fn valid_key(key: &str) -> Result<String> {
    let k = key.trim().to_ascii_uppercase();
    let shaped = (2..=10).contains(&k.len())
        && k.starts_with(|c: char| c.is_ascii_uppercase())
        && k.chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit());
    if !shaped {
        return invalid(format!(
            "project key `{key}` must be 2-10 letters or digits, starting with a letter"
        ));
    }
    if k == CROSS_KEY {
        return invalid(format!(
            "`{CROSS_KEY}` is reserved for cross-project issues"
        ));
    }
    Ok(k)
}

fn check_key_free(conn: &Connection, key: &str) -> Result<()> {
    let taken: bool = conn.query_row(
        "select exists (select 1 from projects where key = ?1)",
        [key],
        |r| r.get(0),
    )?;
    if taken {
        invalid(format!("project key {key} is taken"))
    } else {
        Ok(())
    }
}

fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() {
        invalid("project name is empty")
    } else {
        Ok(name)
    }
}

pub fn create_project(conn: &Connection, name: &str, key: &str) -> Result<Project> {
    let (name, key) = (valid_name(name)?, valid_key(key)?);
    check_key_free(conn, &key)?;
    conn.execute(
        "insert into projects (id, key, name, created_at)
         values ('local:' || lower(hex(randomblob(8))), ?1, ?2, ?3)",
        params![key, name, now()],
    )?;
    project(conn, &key)
}

/// Renaming a key only affects new issues; existing identifiers never change.
pub fn update_project(
    conn: &Connection,
    key: &str,
    new_key: Option<&str>,
    name: Option<&str>,
) -> Result<Project> {
    let (id, mut key) = project_row(conn, key)?;
    if let Some(name) = name {
        conn.execute(
            "update projects set name = ?1 where id = ?2",
            params![valid_name(name)?, id],
        )?;
    }
    if let Some(new_key) = new_key {
        let new_key = valid_key(new_key)?;
        if new_key != key {
            check_key_free(conn, &new_key)?;
            conn.execute(
                "update projects set key = ?1 where id = ?2",
                params![new_key, id],
            )?;
            key = new_key;
        }
    }
    project(conn, &key)
}

// ---------------------------------------------------------------- labels

pub fn labels(conn: &Connection) -> Result<Vec<Label>> {
    let mut stmt = conn.prepare(
        "select l.name, l.color, (select count(*) from issue_labels il where il.label_id = l.id)
         from labels l order by l.name collate nocase",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(Label {
            name: r.get(0)?,
            color: r.get(1)?,
            issues: r.get(2)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Finds a label case-insensitively, creating it on first use.
fn label_row(conn: &Connection, name: &str) -> Result<i64> {
    let name = name.trim();
    if name.is_empty() || name.len() > 40 || name.contains('|') {
        return invalid(format!(
            "label `{name}` must be 1-40 characters, without `|`"
        ));
    }
    let found = conn
        .query_row(
            "select id from labels where name = ?1 collate nocase",
            [name],
            |r| r.get(0),
        )
        .optional()?;
    if let Some(id) = found {
        return Ok(id);
    }
    let color = LABEL_COLORS[name
        .to_ascii_lowercase()
        .bytes()
        .map(usize::from)
        .sum::<usize>()
        % LABEL_COLORS.len()];
    conn.execute(
        "insert into labels (name, color) values (?1, ?2)",
        [name, color],
    )?;
    Ok(conn.last_insert_rowid())
}

// ---------------------------------------------------------------- issues

const SUMMARY_SELECT: &str =
    "select i.key || '-' || i.number, i.title, i.status, i.priority, i.assignee,
  (select group_concat(p.key, '|' order by p.key)
   from issue_projects ip join projects p on p.id = ip.project_id where ip.issue_id = i.id),
  (select group_concat(l.name, '|' order by l.name collate nocase)
   from issue_labels il join labels l on l.id = il.label_id where il.issue_id = i.id),
  (select pi.key || '-' || pi.number from issues pi where pi.id = i.parent_id),
  exists (select 1 from blocks b join issues x on x.id = b.blocker_id
          where b.blocked_id = i.id and x.status not in ('done', 'canceled')),
  (select case when min(l.archived) = 0 then 'live' when count(*) > 0 then 'archived' end
   from orca_links l where l.issue_id = i.id),
  (select max(l.pr_number) from orca_links l where l.issue_id = i.id)
from issues i";

/// Active work first, then priority (none last), then board position.
const ORDER: &str = "order by
  case i.status when 'in_progress' then 0 when 'in_review' then 1 when 'todo' then 2
                when 'backlog' then 3 when 'done' then 4 else 5 end,
  case i.priority when 0 then 5 else i.priority end,
  i.position";

const READY: &str = "i.status = 'todo'
  and not exists (select 1 from blocks b join issues x on x.id = b.blocker_id
                  where b.blocked_id = i.id and x.status not in ('done', 'canceled'))
  and not exists (select 1 from issues c where c.parent_id = i.id and c.status not in ('done', 'canceled'))";

/// The board's manual order: columns show issues by their dragged position.
const BOARD_ORDER: &str = "order by i.position";

fn summaries(conn: &Connection, cond: &str, args: impl rusqlite::Params) -> Result<Vec<Summary>> {
    summaries_by(conn, cond, ORDER, args)
}

fn summaries_by(
    conn: &Connection,
    cond: &str,
    order: &str,
    args: impl rusqlite::Params,
) -> Result<Vec<Summary>> {
    let mut stmt = conn.prepare(&format!("{SUMMARY_SELECT} where {cond} {order}"))?;
    let list = |v: Option<String>| -> Vec<String> {
        v.map(|s| s.split('|').map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let rows = stmt.query_map(args, |r| {
        Ok(Summary {
            id: r.get(0)?,
            title: r.get(1)?,
            status: r.get(2)?,
            priority: PRIORITIES[r.get::<_, i64>(3)? as usize],
            assignee: r.get(4)?,
            projects: list(r.get(5)?),
            labels: list(r.get(6)?),
            parent: r.get(7)?,
            blocked: r.get(8)?,
            orca: r.get(9)?,
            pr: r.get(10)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Each word becomes a quoted prefix term, so user text can't break FTS5 syntax.
fn fts_query(q: &str) -> String {
    q.split_whitespace()
        .map(|w| format!("\"{}\"*", w.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

fn filter_sql(f: &Filter) -> Result<(String, Vec<Sql>)> {
    let mut cond = Vec::new();
    let mut args: Vec<Sql> = Vec::new();
    let text = |s: &str| Sql::Text(s.trim().to_owned());

    if f.ready {
        cond.push(READY.to_owned());
    } else {
        let wanted: Vec<&str> = match f.status.as_deref().map(str::trim) {
            None | Some("") => ACTIVE.to_vec(),
            Some("all") => STATUSES.to_vec(),
            Some(list) => list
                .split(',')
                .map(|s| status(s.trim()))
                .collect::<Result<_>>()?,
        };
        cond.push(format!(
            "i.status in ({})",
            vec!["?"; wanted.len()].join(", ")
        ));
        args.extend(wanted.into_iter().map(text));
    }
    if let Some(p) = &f.project {
        cond.push(
            "(i.key = upper(?) or exists (select 1 from issue_projects ip join projects p on p.id = ip.project_id
              where ip.issue_id = i.id and p.key = upper(?)))"
                .into(),
        );
        args.extend([text(p), text(p)]);
    }
    match f.assignee.as_deref().map(unless_none) {
        Some(None) => cond.push("i.assignee is null".into()),
        Some(Some(a)) => {
            cond.push("i.assignee = ?".into());
            args.push(Sql::Text(a));
        }
        None => {}
    }
    if let Some(l) = &f.label {
        cond.push(
            "exists (select 1 from issue_labels il join labels l on l.id = il.label_id
                     where il.issue_id = i.id and l.name = ? collate nocase)"
                .into(),
        );
        args.push(text(l));
    }
    if let Some(p) = &f.priority {
        cond.push("i.priority = ?".into());
        args.push(Sql::Integer(priority(p.trim())?));
    }
    if let Some(p) = &f.parent {
        let (key, number) = parse_id(p)?;
        cond.push("i.parent_id = (select id from issues where key = ? and number = ?)".into());
        args.extend([Sql::Text(key), Sql::Integer(number)]);
    }
    if let Some(q) = f.q.as_deref().map(fts_query).filter(|q| !q.is_empty()) {
        cond.push("i.id in (select rowid from issues_fts where issues_fts match ?)".into());
        args.push(Sql::Text(q));
    }
    Ok((cond.join(" and "), args))
}

/// Like `list_issues`, in the board's manual order.
pub fn board_issues(conn: &Connection, f: &Filter) -> Result<Vec<Summary>> {
    let (cond, args) = filter_sql(f)?;
    summaries_by(conn, &cond, BOARD_ORDER, params_from_iter(args))
}

pub fn list_issues(conn: &Connection, f: &Filter) -> Result<Vec<Summary>> {
    let (cond, args) = filter_sql(f)?;
    summaries(conn, &cond, params_from_iter(args))
}

fn detail(conn: &Connection, id: i64) -> Result<Detail> {
    let summary = summaries(conn, "i.id = ?1", [id])?
        .pop()
        .ok_or_else(|| Error::NotFound("issue not found".into()))?;
    let iso = |col: &str| format!("strftime('%Y-%m-%dT%H:%M:%SZ', {col} / 1000, 'unixepoch')");
    let sql = format!(
        "select description, created_by, {}, {}, {} from issues where id = ?1",
        iso("created_at"),
        iso("updated_at"),
        iso("completed_at")
    );
    let (description, created_by, created_at, updated_at, completed_at) =
        conn.query_row(&sql, [id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
        })?;
    Ok(Detail {
        summary,
        description,
        created_by,
        created_at,
        updated_at,
        completed_at,
        children: summaries(conn, "i.parent_id = ?1", [id])?,
        blocked_by: summaries(
            conn,
            "i.id in (select blocker_id from blocks where blocked_id = ?1)",
            [id],
        )?,
        blocking: summaries(
            conn,
            "i.id in (select blocked_id from blocks where blocker_id = ?1)",
            [id],
        )?,
        worktrees: worktrees(conn, id)?,
    })
}

fn worktrees(conn: &Connection, id: i64) -> Result<Vec<Worktree>> {
    let mut stmt = conn.prepare(
        "select l.worktree_key, coalesce(p.key, l.project_id), l.orca_status, l.pr_number, l.archived
         from orca_links l left join projects p on p.id = l.project_id
         where l.issue_id = ?1 order by l.archived, l.rowid",
    )?;
    let rows = stmt.query_map([id], |r| {
        Ok(Worktree {
            worktree: r.get(0)?,
            project: r.get(1)?,
            status: r.get(2)?,
            pr: r.get(3)?,
            archived: r.get(4)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn show_issue(conn: &Connection, id: &str) -> Result<Detail> {
    detail(conn, issue_row(conn, id)?)
}

pub fn create_issue(conn: &Connection, new: NewIssue) -> Result<Detail> {
    let title = new.title.trim();
    if title.is_empty() {
        return invalid("title is empty");
    }
    let status = status(new.status.as_deref().unwrap_or("todo"))?;
    let priority = priority(new.priority.as_deref().unwrap_or("none"))?;

    let tx = conn.unchecked_transaction()?;
    let parent = new
        .parent
        .as_deref()
        .map(|p| issue_row(&tx, p))
        .transpose()?;
    let mut projects: Vec<(String, String)> = Vec::new();
    for key in &new.projects {
        let p = project_row(&tx, key)?;
        if !projects.contains(&p) {
            projects.push(p);
        }
    }
    // A sub-issue with no projects of its own belongs where its parent does.
    if let (true, Some(parent)) = (projects.is_empty(), parent) {
        let mut stmt = tx.prepare(
            "select p.id, p.key from issue_projects ip join projects p on p.id = ip.project_id where ip.issue_id = ?1",
        )?;
        projects = stmt
            .query_map([parent], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
    }
    let key = match projects.as_slice() {
        [(_, key)] => key.clone(),
        _ => CROSS_KEY.to_owned(),
    };
    let number: i64 = tx.query_row(
        "insert into counters (key, last) values (?1, 1)
         on conflict (key) do update set last = last + 1 returning last",
        [&key],
        |r| r.get(0),
    )?;
    let now = now();
    tx.execute(
        "insert into issues (key, number, title, description, status, priority, assignee, parent_id,
                             position, created_by, created_at, updated_at, completed_at)
         values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, (select coalesce(max(position), 0) + 1 from issues),
                 ?9, ?10, ?10, case when ?5 in ('done', 'canceled') then ?10 end)",
        params![
            key,
            number,
            title,
            new.description,
            status,
            priority,
            new.assignee.as_deref().and_then(unless_none),
            parent,
            new.created_by.as_deref().and_then(unless_none),
            now
        ],
    )?;
    let id = tx.last_insert_rowid();
    for (project_id, _) in &projects {
        tx.execute(
            "insert into issue_projects (issue_id, project_id) values (?1, ?2)",
            params![id, project_id],
        )?;
    }
    for label in &new.labels {
        let label_id = label_row(&tx, label)?;
        tx.execute(
            "insert or ignore into issue_labels (issue_id, label_id) values (?1, ?2)",
            params![id, label_id],
        )?;
    }
    tx.commit()?;
    detail(conn, id)
}

pub fn update_issue(conn: &Connection, issue: &str, p: Patch) -> Result<Detail> {
    let tx = conn.unchecked_transaction()?;
    let id = issue_row(&tx, issue)?;
    let set = |col: &str, v: &dyn ToSql| {
        tx.execute(
            &format!("update issues set {col} = ?1 where id = ?2"),
            (v, id),
        )
    };

    if let Some(title) = &p.title {
        let title = title.trim();
        if title.is_empty() {
            return invalid("title is empty");
        }
        set("title", &title)?;
    }
    if let Some(d) = &p.description {
        set("description", d)?;
    }
    if let Some(s) = &p.status {
        set_status(&tx, id, status(s.trim())?)?;
    }
    if let Some(pr) = &p.priority {
        set("priority", &priority(pr.trim())?)?;
    }
    if let Some(a) = &p.assignee {
        set("assignee", &unless_none(a))?;
    }
    if let Some(par) = &p.parent {
        let parent = match unless_none(par) {
            None => None,
            Some(par) => {
                let parent = issue_row(&tx, &par)?;
                if has_ancestor(&tx, parent, id)? {
                    return invalid(format!(
                        "{par} is {issue} or under it; that would make a loop"
                    ));
                }
                Some(parent)
            }
        };
        set("parent_id", &parent)?;
    }
    for label in &p.add_labels {
        let label_id = label_row(&tx, label)?;
        tx.execute(
            "insert or ignore into issue_labels (issue_id, label_id) values (?1, ?2)",
            params![id, label_id],
        )?;
    }
    for label in &p.remove_labels {
        tx.execute(
            "delete from issue_labels where issue_id = ?1
               and label_id = (select id from labels where name = ?2 collate nocase)",
            params![id, label.trim()],
        )?;
    }
    for key in &p.add_projects {
        let (project_id, _) = project_row(&tx, key)?;
        tx.execute(
            "insert or ignore into issue_projects (issue_id, project_id) values (?1, ?2)",
            params![id, project_id],
        )?;
    }
    for key in &p.remove_projects {
        tx.execute(
            "delete from issue_projects where issue_id = ?1
               and project_id = (select id from projects where key = upper(?2))",
            params![id, key.trim()],
        )?;
    }
    let neighbour = |id: &Option<String>| -> Result<Option<f64>> {
        match id.as_deref().and_then(unless_none) {
            None => Ok(None),
            Some(id) => Ok(Some(tx.query_row(
                "select position from issues where id = ?1",
                [issue_row(&tx, &id)?],
                |r| r.get(0),
            )?)),
        }
    };
    // ponytail: halving gaps runs out of float precision after ~50 drops into the same gap;
    // renumber positions if that ever happens.
    let position = match (neighbour(&p.after)?, neighbour(&p.before)?) {
        (Some(a), Some(b)) => Some((a + b) / 2.0),
        (Some(a), None) => Some(a + 1.0),
        (None, Some(b)) => Some(b - 1.0),
        (None, None) => None,
    };
    if let Some(position) = position {
        set("position", &position)?;
    }
    set("updated_at", &now())?;
    tx.commit()?;
    detail(conn, id)
}

/// Changes an issue's status, stamping completion, if it differs. Callers check the status is valid.
pub(crate) fn set_status(conn: &Connection, id: i64, status: &str) -> Result<()> {
    conn.execute(
        "update issues set status = ?1, updated_at = ?2,
           completed_at = case when ?1 in ('done', 'canceled') then coalesce(completed_at, ?2) end
         where id = ?3 and status <> ?1",
        params![status, now(), id],
    )?;
    Ok(())
}

/// Walks up the parent chain from `start` (inclusive); true if it reaches `target`.
fn has_ancestor(conn: &Connection, start: i64, target: i64) -> Result<bool> {
    Ok(conn.query_row(
        "with recursive up(id) as (
           select ?1 union select i.parent_id from issues i join up on i.id = up.id where i.parent_id is not null)
         select exists (select 1 from up where id = ?2)",
        params![start, target],
        |r| r.get(0),
    )?)
}

pub fn delete_issue(conn: &Connection, issue: &str) -> Result<()> {
    let id = issue_row(conn, issue)?;
    conn.execute("delete from issues where id = ?1", [id])?;
    Ok(())
}

/// Records that `blocker` must finish before `blocked` can start.
pub fn block(conn: &Connection, blocked: &str, blocker: &str) -> Result<Detail> {
    let tx = conn.unchecked_transaction()?;
    let (a, b) = (issue_row(&tx, blocked)?, issue_row(&tx, blocker)?);
    if a == b {
        return invalid("an issue can't block itself");
    }
    // Would `b` blocking `a` close a loop? Only if `a` already blocks `b`, directly or not.
    let loops: bool = tx.query_row(
        "with recursive down(id) as (
           select ?1 union select b.blocked_id from blocks b join down on b.blocker_id = down.id)
         select exists (select 1 from down where id = ?2)",
        params![a, b],
        |r| r.get(0),
    )?;
    if loops {
        return invalid(format!(
            "{blocked} already blocks {blocker}; that would make a loop"
        ));
    }
    tx.execute(
        "insert or ignore into blocks (blocker_id, blocked_id) values (?1, ?2)",
        params![b, a],
    )?;
    tx.execute(
        "update issues set updated_at = ?1 where id = ?2",
        params![now(), a],
    )?;
    tx.commit()?;
    detail(conn, a)
}

pub fn unblock(conn: &Connection, blocked: &str, blocker: &str) -> Result<Detail> {
    let (a, b) = (issue_row(conn, blocked)?, issue_row(conn, blocker)?);
    conn.execute(
        "delete from blocks where blocker_id = ?1 and blocked_id = ?2",
        params![b, a],
    )?;
    detail(conn, a)
}

/// The top ready issue. With `claim`, it skips issues assigned to someone else,
/// then assigns the pick to `claim` and starts it. Atomic because callers hold the lock.
pub fn next(conn: &Connection, f: &Filter, claim: Option<&str>) -> Result<Option<Detail>> {
    let f = Filter {
        ready: true,
        ..f.clone()
    };
    let pick = list_issues(conn, &f)?
        .into_iter()
        .find(|s| claim.is_none_or(|who| s.assignee.as_deref().is_none_or(|a| a == who)));
    let Some(pick) = pick else { return Ok(None) };
    match claim {
        Some(who) => update_issue(
            conn,
            &pick.id,
            Patch {
                assignee: Some(who.into()),
                status: Some("in_progress".into()),
                ..Default::default()
            },
        )
        .map(Some),
        None => show_issue(conn, &pick.id).map(Some),
    }
}

// ---------------------------------------------------------------- views

/// Applies the saved view named in `f.view`, with any field set in `f` winning.
pub fn with_view(conn: &Connection, f: Filter) -> Result<Filter> {
    let Some(name) = f.view.as_deref() else {
        return Ok(f);
    };
    let json: String = conn
        .query_row(
            "select filter from views where name = ?1",
            [name.trim()],
            |r| r.get(0),
        )
        .optional()?
        .ok_or_else(|| Error::NotFound(format!("no view `{name}`")))?;
    let base: Filter = serde_json::from_str(&json)
        .map_err(|e| Error::Invalid(format!("view `{name}` is unreadable: {e}")))?;
    Ok(Filter {
        status: f.status.or(base.status),
        project: f.project.or(base.project),
        assignee: f.assignee.or(base.assignee),
        label: f.label.or(base.label),
        priority: f.priority.or(base.priority),
        q: f.q.or(base.q),
        parent: f.parent.or(base.parent),
        ready: f.ready || base.ready,
        view: None,
    })
}

pub fn views(conn: &Connection) -> Result<Vec<View>> {
    let mut stmt = conn.prepare("select name, filter from views order by name collate nocase")?;
    let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
    rows.map(|row| {
        let (name, json) = row?;
        let filter = serde_json::from_str(&json).unwrap_or_default();
        Ok(View { name, filter })
    })
    .collect()
}

/// Creates or replaces a view.
pub fn save_view(conn: &Connection, name: &str, mut filter: Filter) -> Result<View> {
    let name = name.trim();
    if name.is_empty() || name.len() > 40 {
        return invalid("view name must be 1-40 characters");
    }
    filter.view = None;
    filter_sql(&filter)?; // reject bad statuses or priorities now, not when the view is used
    let json = serde_json::to_string(&filter).map_err(|e| Error::Invalid(e.to_string()))?;
    conn.execute(
        "insert into views (name, filter) values (?1, ?2) on conflict (name) do update set filter = excluded.filter",
        params![name, json],
    )?;
    Ok(View {
        name: name.to_owned(),
        filter,
    })
}

pub fn delete_view(conn: &Connection, name: &str) -> Result<()> {
    match conn.execute("delete from views where name = ?1", [name.trim()])? {
        0 => Err(Error::NotFound(format!("no view `{name}`"))),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("pragma foreign_keys = on").unwrap();
        migrate(&conn).unwrap();
        conn
    }

    fn new(title: &str, projects: &[&str]) -> NewIssue {
        NewIssue {
            title: title.into(),
            projects: projects.iter().map(|p| p.to_string()).collect(),
            ..Default::default()
        }
    }

    fn add(conn: &Connection, title: &str, projects: &[&str]) -> String {
        create_issue(conn, new(title, projects)).unwrap().summary.id
    }

    fn search(conn: &Connection, q: &str) -> Vec<i64> {
        let mut stmt = conn
            .prepare("select rowid from issues_fts where issues_fts match ?1")
            .unwrap();
        stmt.query_map([q], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    #[test]
    fn migrates_once_and_keeps_search_in_sync() {
        let conn = mem();
        migrate(&conn).unwrap(); // second run is a no-op
        let v: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(v, MIGRATIONS.len() as i64);

        add(&conn, "Fix checkout rounding", &[]);
        assert_eq!(search(&conn, "rounding"), [1]);
        conn.execute(
            "update issues set title = 'Fix webhook retries' where id = 1",
            [],
        )
        .unwrap();
        assert!(search(&conn, "rounding").is_empty());
        assert_eq!(search(&conn, "webhook"), [1]);
        conn.execute("delete from issues where id = 1", []).unwrap();
        assert!(search(&conn, "webhook").is_empty());
    }

    #[test]
    fn identifiers_follow_projects_and_are_never_reused() {
        let conn = mem();
        create_project(&conn, "Shop", "sho").unwrap();
        create_project(&conn, "Api", "API").unwrap();
        assert!(create_project(&conn, "Again", "SHO").is_err());
        assert!(create_project(&conn, "Reserved", "SPOT").is_err());

        assert_eq!(add(&conn, "a", &["SHO"]), "SHO-1");
        assert_eq!(add(&conn, "b", &["sho", "SHO"]), "SHO-2"); // duplicates collapse
        assert_eq!(add(&conn, "c", &["SHO", "API"]), "SPOT-1");
        assert_eq!(add(&conn, "d", &[]), "SPOT-2");

        let child = create_issue(
            &conn,
            NewIssue {
                parent: Some("SHO-1".into()),
                ..new("e", &[])
            },
        )
        .unwrap();
        assert_eq!(child.summary.id, "SHO-3");
        assert_eq!(child.summary.projects, ["SHO"]);

        delete_issue(&conn, "SHO-3").unwrap();
        assert_eq!(add(&conn, "f", &["SHO"]), "SHO-4");

        update_project(&conn, "SHO", Some("SH"), None).unwrap();
        assert_eq!(add(&conn, "g", &["SH"]), "SH-1");
        assert_eq!(show_issue(&conn, "sho-1").unwrap().summary.projects, ["SH"]);
    }

    #[test]
    fn next_respects_priority_blockers_children_and_claims() {
        let conn = mem();
        let prio = |t: &str, p: &str| {
            create_issue(
                &conn,
                NewIssue {
                    priority: Some(p.into()),
                    ..new(t, &[])
                },
            )
            .unwrap()
            .summary
            .id
        };
        let low = prio("low", "low");
        let high = prio("high", "high");
        let plain = add(&conn, "plain", &[]);
        let pick = |claim: Option<&str>| {
            next(&conn, &Filter::default(), claim)
                .unwrap()
                .map(|d| d.summary.id)
        };
        let patch = |id: &str, p: Patch| update_issue(&conn, id, p).unwrap();

        assert_eq!(pick(None), Some(high.clone()), "highest priority first");
        block(&conn, &high, &low).unwrap();
        assert_eq!(pick(None), Some(low.clone()), "blocked issues wait");

        let sub = create_issue(
            &conn,
            NewIssue {
                parent: Some(low.clone()),
                ..new("sub", &[])
            },
        )
        .unwrap()
        .summary
        .id;
        assert_eq!(
            pick(None),
            Some(plain.clone()),
            "open sub-issues hold the parent back"
        );

        patch(
            &plain,
            Patch {
                assignee: Some("codex".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            pick(Some("claude")),
            Some(sub.clone()),
            "claims skip others' issues"
        );
        let claimed = show_issue(&conn, &sub).unwrap().summary;
        assert_eq!(
            (claimed.status.as_str(), claimed.assignee.as_deref()),
            ("in_progress", Some("claude"))
        );

        patch(
            &sub,
            Patch {
                status: Some("done".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            pick(None),
            Some(low.clone()),
            "parent is ready once its sub-issues finish"
        );
        patch(
            &low,
            Patch {
                status: Some("done".into()),
                ..Default::default()
            },
        );
        assert_eq!(pick(None), Some(high), "finished blockers release");
    }

    #[test]
    fn board_moves_land_between_neighbours() {
        let conn = mem();
        let [a, b, c] = ["a", "b", "c"].map(|t| add(&conn, t, &[]));
        let order = || -> Vec<String> {
            board_issues(&conn, &Filter::default())
                .unwrap()
                .into_iter()
                .map(|s| s.id)
                .collect()
        };
        let mv = |id: &str, after: Option<&str>, before: Option<&str>| {
            let p = Patch {
                after: after.map(Into::into),
                before: before.map(Into::into),
                ..Default::default()
            };
            update_issue(&conn, id, p).unwrap();
        };
        assert_eq!(order(), [a.clone(), b.clone(), c.clone()]);
        mv(&c, Some(&a), Some(&b));
        assert_eq!(order(), [a.clone(), c.clone(), b.clone()]);
        mv(&a, None, Some(&c));
        assert_eq!(order(), [a.clone(), c.clone(), b.clone()], "top stays top");
        mv(&a, Some(&b), None);
        assert_eq!(order(), [c.clone(), b.clone(), a.clone()], "to the bottom");
    }

    #[test]
    fn loops_are_refused() {
        let conn = mem();
        let [a, b, c] = ["a", "b", "c"].map(|t| add(&conn, t, &[]));
        block(&conn, &b, &a).unwrap();
        block(&conn, &c, &b).unwrap();
        assert!(block(&conn, &a, &c).is_err(), "a → b → c → a");
        assert!(block(&conn, &a, &a).is_err());

        let parent = |child: &str, p: &str| {
            update_issue(
                &conn,
                child,
                Patch {
                    parent: Some(p.into()),
                    ..Default::default()
                },
            )
        };
        parent(&b, &a).unwrap();
        parent(&c, &b).unwrap();
        assert!(parent(&a, &c).is_err());
        assert!(parent(&a, &a).is_err());
        parent(&c, "none").unwrap();
        assert_eq!(show_issue(&conn, &c).unwrap().summary.parent, None);
    }

    #[test]
    fn filters_and_views() {
        let conn = mem();
        create_project(&conn, "Shop", "SHO").unwrap();
        create_issue(
            &conn,
            NewIssue {
                labels: vec!["Bug".into()],
                ..new("Fix checkout-rounding", &["SHO"])
            },
        )
        .unwrap();
        create_issue(
            &conn,
            NewIssue {
                status: Some("done".into()),
                labels: vec!["bug".into()],
                ..new("Old", &[])
            },
        )
        .unwrap();
        let ids = |f: Filter| {
            list_issues(&conn, &f)
                .unwrap()
                .into_iter()
                .map(|s| s.id)
                .collect::<Vec<_>>()
        };

        assert_eq!(
            ids(Filter::default()),
            ["SHO-1"],
            "done is hidden by default"
        );
        assert_eq!(
            ids(Filter {
                status: Some("all".into()),
                label: Some("BUG".into()),
                ..Default::default()
            })
            .len(),
            2
        );
        assert_eq!(
            labels(&conn).unwrap().len(),
            1,
            "labels match case-insensitively"
        );
        assert_eq!(
            ids(Filter {
                q: Some("round".into()),
                ..Default::default()
            }),
            ["SHO-1"]
        );
        assert!(
            list_issues(
                &conn,
                &Filter {
                    q: Some("\"odd -input* (".into()),
                    ..Default::default()
                }
            )
            .is_ok()
        );
        assert!(
            list_issues(
                &conn,
                &Filter {
                    status: Some("nope".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );

        save_view(
            &conn,
            "done",
            Filter {
                status: Some("done".into()),
                ..Default::default()
            },
        )
        .unwrap();
        let viewed = with_view(
            &conn,
            Filter {
                view: Some("done".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(ids(viewed), ["SPOT-1"]);
        let overridden = with_view(
            &conn,
            Filter {
                view: Some("done".into()),
                status: Some("todo".into()),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(ids(overridden), ["SHO-1"], "flags beat the view");
        assert!(
            save_view(
                &conn,
                "bad",
                Filter {
                    priority: Some("huge".into()),
                    ..Default::default()
                }
            )
            .is_err()
        );
    }
}
