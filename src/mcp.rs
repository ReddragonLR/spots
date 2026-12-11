//! `spots mcp`: Spots's tools for Claude Code, Claude Desktop and other MCP clients, over stdio.
//!
//! Each tool is a CLI command. Its arguments become the same flags, go through the same parser,
//! and make the same one API call, so the tools can't drift from the CLI. Results are TOON.

use std::io::{self, BufRead, Write};

use serde_json::{Map, Value, json};

use crate::output;

/// Protocol versions this server speaks; the first is what it offers a client asking for another.
const VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
Spots is the user's task tracker, shared by the user and their coding agents. These tools find, \
create and change its issues; the user sees every change live on the Spots board.
- Ids: KEY-n for an issue in one project (SHO-12); SPOT-n for one in several projects or none. Ids never change.
- Statuses: backlog, todo, in_progress, in_review, done, canceled. Priorities: urgent, high, medium, low, none.
- Results are TOON: a list starts with a header naming its columns, such as issues[2]{id,title,status}:, then one line per row.
- To pick up work, next_issue with claim takes the highest-priority ready issue and assigns it to you. \
When it's finished, update_issue to in_review with a short summary of what changed.
- Labels are created on first use; check list_labels and reuse one rather than add a near-duplicate.";

struct Tool {
    name: &'static str,
    /// The CLI command, e.g. `issue update`.
    cmd: &'static [&'static str],
    /// Arguments the CLI takes positionally, in order.
    positional: &'static [&'static str],
    required: &'static [&'static str],
    read_only: bool,
    description: &'static str,
    properties: Value,
}

fn text(description: &str) -> Value {
    json!({ "type": "string", "description": description })
}

fn one_of(description: &str, values: &[&str]) -> Value {
    json!({ "type": "string", "description": description, "enum": values })
}

fn list(description: &str) -> Value {
    json!({ "type": "array", "items": { "type": "string" }, "description": description })
}

fn flag(description: &str) -> Value {
    json!({ "type": "boolean", "description": description })
}

const STATUSES: &[&str] = &[
    "backlog",
    "todo",
    "in_progress",
    "in_review",
    "done",
    "canceled",
];
const PRIORITIES: &[&str] = &["urgent", "high", "medium", "low", "none"];

fn tools() -> Vec<Tool> {
    let id = || text("Issue id, such as SHO-12");
    vec![
        Tool {
            name: "list_issues",
            cmd: &["issue", "list"],
            positional: &[],
            required: &[],
            read_only: true,
            description: "List issues, most urgent first: all but done and canceled unless status says otherwise.",
            properties: json!({
                "status": text("Comma-separated statuses, or `all`"),
                "project": text("Project key, such as SHO; also matches issues shared with other projects"),
                "assignee": text("Who it's assigned to, or `none` for unassigned"),
                "label": text("Label name"),
                "priority": one_of("Priority", PRIORITIES),
                "q": text("Search titles and descriptions; each word matches as a prefix"),
                "parent": text("Only sub-issues of this issue id"),
                "ready": flag("Only issues ready to start: todo, unblocked, and no open sub-issues"),
                "view": text("Start from a saved view (list_views); other arguments override it"),
            }),
        },
        Tool {
            name: "show_issue",
            cmd: &["issue", "show"],
            positional: &["id"],
            required: &["id"],
            read_only: true,
            description: "One issue with its description, sub-issues, blockers and Orca worktrees.",
            properties: json!({ "id": id() }),
        },
        Tool {
            name: "next_issue",
            cmd: &["next"],
            positional: &[],
            required: &[],
            read_only: false,
            description: "The most urgent issue ready to start (todo, unblocked, no open sub-issues). \
                With claim, it is also assigned to you and set in progress, atomically, so no one else \
                takes it. `issue: null` means nothing is ready.",
            properties: json!({
                "project": text("Only this project key"),
                "assignee": text("Only issues assigned to this person or agent"),
                "label": text("Only issues with this label"),
                "claim": flag("Assign it to you and set it in progress"),
            }),
        },
        Tool {
            name: "create_issue",
            cmd: &["issue", "create"],
            positional: &["title"],
            required: &["title"],
            read_only: false,
            description: "Create an issue. One project gives it an id like SHO-12; several or none give SPOT-n.",
            properties: json!({
                "title": text("Short title"),
                "project": list("Project keys (list_projects). Sub-issues default to the parent's"),
                "description": text("Markdown"),
                "status": one_of("Default todo", STATUSES),
                "priority": one_of("Default none", PRIORITIES),
                "assignee": text("A person or agent name, such as claude"),
                "label": list("Label names"),
                "parent": text("Make it a sub-issue of this issue id"),
            }),
        },
        Tool {
            name: "update_issue",
            cmd: &["issue", "update"],
            positional: &["id"],
            required: &["id"],
            read_only: false,
            description: "Change an issue. Only the fields you pass change.",
            properties: json!({
                "id": id(),
                "title": text("New title"),
                "description": text("Markdown. Replaces the whole description: to add to it, \
                    read it with show_issue and send the old text with your addition"),
                "status": one_of("New status", STATUSES),
                "priority": one_of("New priority", PRIORITIES),
                "assignee": text("A person or agent name, or `none` to unassign"),
                "parent": text("Parent issue id, or `none` to make it top-level"),
                "add_label": list("Labels to add"),
                "remove_label": list("Labels to remove"),
                "add_project": list("Project keys to add"),
                "remove_project": list("Project keys to remove"),
            }),
        },
        Tool {
            name: "block_issue",
            cmd: &["issue", "block"],
            positional: &["id"],
            required: &["id", "by"],
            read_only: false,
            description: "Record that one issue must be done before another can start.",
            properties: json!({
                "id": text("The issue that has to wait"),
                "by": text("The issue that must be done first"),
            }),
        },
        Tool {
            name: "unblock_issue",
            cmd: &["issue", "unblock"],
            positional: &["id"],
            required: &["id", "by"],
            read_only: false,
            description: "Remove a blocker recorded with block_issue.",
            properties: json!({
                "id": text("The issue that was waiting"),
                "by": text("The blocker to remove"),
            }),
        },
        Tool {
            name: "list_projects",
            cmd: &["project", "list"],
            positional: &[],
            required: &[],
            read_only: true,
            description: "Projects, with their keys and open issue counts.",
            properties: json!({}),
        },
        Tool {
            name: "create_project",
            cmd: &["project", "create"],
            positional: &["name"],
            required: &["name", "key"],
            read_only: false,
            description: "Create a project. Orca's projects appear in Spots by themselves; this is for others.",
            properties: json!({
                "name": text("Project name"),
                "key": text("2 to 10 capital letters or digits, starting with a letter; it prefixes issue ids"),
            }),
        },
        Tool {
            name: "list_labels",
            cmd: &["labels"],
            positional: &[],
            required: &[],
            read_only: true,
            description: "Labels in use.",
            properties: json!({}),
        },
        Tool {
            name: "list_views",
            cmd: &["view", "list"],
            positional: &[],
            required: &[],
            read_only: true,
            description: "Saved views: named filters for list_issues.",
            properties: json!({}),
        },
        Tool {
            name: "start_in_orca",
            cmd: &["start"],
            positional: &["id"],
            required: &["id"],
            read_only: false,
            description: "Start an issue in Orca: Orca makes a worktree for it and launches a coding agent \
                with a brief. Waits until the worktree exists, up to 3 minutes. Needs Orca connected to Spots.",
            properties: json!({
                "id": id(),
                "agent": text("Orca agent id, such as claude or codex; default: Orca's default agent"),
            }),
        },
    ]
}

impl Tool {
    fn listing(&self) -> Value {
        let mut annotations = json!({ "readOnlyHint": self.read_only });
        if !self.read_only {
            // Only update_issue overwrites what was there; nothing here deletes.
            annotations["destructiveHint"] = json!(self.name == "update_issue");
        }
        json!({
            "name": self.name,
            "description": self.description,
            "inputSchema": {
                "type": "object",
                "properties": self.properties,
                "required": self.required,
                "additionalProperties": false,
            },
            "annotations": annotations,
        })
    }

    /// The CLI arguments for a call: flags first, then `--` and the positional ones.
    fn argv(&self, args: &Map<String, Value>) -> Result<Vec<String>, String> {
        let known = self
            .properties
            .as_object()
            .expect("properties is an object");
        let mut argv: Vec<String> = std::iter::once("spots")
            .chain(self.cmd.iter().copied())
            .map(String::from)
            .collect();
        for name in self.required {
            if args.get(*name).is_none_or(Value::is_null) {
                return Err(format!("{} needs `{name}`", self.name));
            }
        }
        for (k, v) in args {
            // Only the tool's own arguments: never the CLI's --url, --token or --as.
            if !known.contains_key(k) {
                return Err(format!("{} has no argument `{k}`", self.name));
            }
            if k == "description" && v == "-" {
                return Err("description `-` would read stdin; send the text itself".into());
            }
            if self.positional.contains(&k.as_str()) {
                continue;
            }
            let flag = format!("--{}", k.replace('_', "-"));
            match v {
                Value::Bool(true) => argv.push(flag),
                Value::Bool(false) | Value::Null => {}
                Value::String(s) => argv.push(format!("{flag}={s}")),
                Value::Array(items) => {
                    for item in items {
                        let s = item.as_str().ok_or(format!("`{k}` takes a list of text"))?;
                        argv.push(format!("{flag}={s}"));
                    }
                }
                _ => return Err(format!("`{k}` should be text")),
            }
        }
        argv.push("--".into());
        for name in self.positional {
            let value = args[*name]
                .as_str()
                .ok_or(format!("`{name}` should be text"))?;
            argv.push(value.into());
        }
        Ok(argv)
    }
}

/// Serves until the client closes stdin. `exec` runs CLI arguments and returns the API's answer.
pub fn serve(exec: impl Fn(Vec<String>) -> Result<Value, String>) -> io::Result<()> {
    let mut out = io::stdout().lock();
    for line in io::stdin().lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(msg) => handle(&msg, &exec),
            Err(e) => Some(error(Value::Null, -32700, format!("not JSON: {e}"))),
        };
        if let Some(reply) = reply {
            writeln!(out, "{reply}")?;
            out.flush()?;
        }
    }
    Ok(())
}

/// The reply to one message. Notifications and responses (no id, or no method) get none.
fn handle(msg: &Value, exec: &impl Fn(Vec<String>) -> Result<Value, String>) -> Option<Value> {
    let id = msg.get("id")?.clone();
    let method = msg.get("method")?.as_str().unwrap_or_default();
    let params = &msg["params"];
    let result = match method {
        "initialize" => {
            let asked = params["protocolVersion"].as_str().unwrap_or_default();
            Ok(json!({
                "protocolVersion": VERSIONS.iter().find(|v| **v == asked).unwrap_or(&VERSIONS[0]),
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "spots", "version": env!("CARGO_PKG_VERSION") },
                "instructions": INSTRUCTIONS,
            }))
        }
        "ping" => Ok(json!({})),
        "tools/list" => {
            Ok(json!({ "tools": tools().iter().map(Tool::listing).collect::<Vec<_>>() }))
        }
        "tools/call" => call(params, exec),
        other => Err((-32601, format!("unknown method {other}"))),
    };
    Some(match result {
        Ok(result) => json!({ "jsonrpc": "2.0", "id": id, "result": result }),
        Err((code, message)) => error(id, code, message),
    })
}

/// A tool's failure (a bad id, the daemon down) is a result the model reads, not a protocol error.
fn call(
    params: &Value,
    exec: &impl Fn(Vec<String>) -> Result<Value, String>,
) -> Result<Value, (i64, String)> {
    let name = params["name"].as_str().unwrap_or_default();
    let tools = tools();
    let tool = tools
        .iter()
        .find(|t| t.name == name)
        .ok_or((-32602, format!("unknown tool {name}")))?;
    let empty = Map::new();
    let args = match &params["arguments"] {
        Value::Null => &empty,
        Value::Object(args) => args,
        _ => return Err((-32602, "arguments should be an object".into())),
    };
    Ok(match tool.argv(args).and_then(exec) {
        Ok(v) => json!({ "content": [{ "type": "text", "text": output::render(&v, false) }] }),
        Err(e) => json!({ "content": [{ "type": "text", "text": e }], "isError": true }),
    })
}

fn error(id: Value, code: i64, message: String) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(tool: &str, args: Value) -> Result<Vec<String>, String> {
        let tools = tools();
        let tool = tools.iter().find(|t| t.name == tool).unwrap();
        tool.argv(args.as_object().unwrap())
    }

    #[test]
    fn tool_arguments_become_cli_flags_and_positionals() {
        assert_eq!(
            argv("create_issue", json!({ "title": "-v is broken", "project": ["SHO", "API"], "label": ["bug"], "assignee": null })).unwrap(),
            ["spots", "issue", "create", "--project=SHO", "--project=API", "--label=bug", "--", "-v is broken"]
        );
        assert_eq!(
            argv("next_issue", json!({ "claim": true, "project": "SHO" })).unwrap(),
            ["spots", "next", "--claim", "--project=SHO", "--"]
        );
        assert_eq!(
            argv("block_issue", json!({ "id": "SHO-2", "by": "SHO-1" })).unwrap(),
            ["spots", "issue", "block", "--by=SHO-1", "--", "SHO-2"]
        );
    }

    #[test]
    fn tools_refuse_cli_options_stdin_and_missing_arguments() {
        assert!(
            argv(
                "show_issue",
                json!({ "id": "SHO-1", "url": "http://elsewhere" })
            )
            .is_err()
        );
        assert!(argv("update_issue", json!({ "id": "SHO-1", "description": "-" })).is_err());
        assert!(argv("block_issue", json!({ "id": "SHO-1" })).is_err());
        assert!(argv("list_issues", json!({ "ready": 1 })).is_err());
    }

    #[test]
    fn the_plugin_runs_this_server_and_matches_the_release() {
        let plugin: Value =
            serde_json::from_str(include_str!("../.claude-plugin/plugin.json")).unwrap();
        assert_eq!(plugin["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(plugin["mcpServers"]["spots"]["command"], "spots");
        assert_eq!(plugin["mcpServers"]["spots"]["args"], json!(["mcp"]));
    }
}
