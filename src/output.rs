//! What the CLI prints: TOON by default (compact for agents), JSON with `--json`.

use serde_json::Value;

pub fn render(v: &Value, json: bool) -> String {
    let pretty = || serde_json::to_string_pretty(v).unwrap_or_default();
    if json {
        return pretty();
    }
    toon_format::encode_default(&tabular(v.clone())).unwrap_or_else(|_| pretty())
}

/// TOON prints an array of objects as a table only when every cell is a plain value.
/// So inside such arrays, lists become `a|b` and nested objects `k=v k=v`.
fn tabular(v: Value) -> Value {
    match v {
        Value::Array(rows) if !rows.is_empty() && rows.iter().all(Value::is_object) => rows
            .into_iter()
            .map(|row| match row {
                Value::Object(m) => m.into_iter().map(|(k, v)| (k, cell(v))).collect(),
                other => other,
            })
            .collect(),
        Value::Array(items) => items.into_iter().map(tabular).collect(),
        Value::Object(m) => m.into_iter().map(|(k, v)| (k, tabular(v))).collect(),
        other => other,
    }
}

fn cell(v: Value) -> Value {
    let joined = |parts: Vec<String>, sep| Value::String(parts.join(sep));
    match v {
        Value::Array(items) => joined(items.iter().map(plain).collect(), "|"),
        Value::Object(m) => joined(
            m.iter().map(|(k, v)| format!("{k}={}", plain(v))).collect(),
            " ",
        ),
        other => other,
    }
}

fn plain(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    #[test]
    fn issue_lists_print_as_one_table() {
        let v = json!({ "issues": [
            { "id": "SHO-1", "title": "Fix rounding", "projects": ["SHO"], "labels": [], "blocked": false },
            { "id": "SPOT-1", "title": "Bump proto", "projects": ["API", "SHO"], "labels": ["bug"], "blocked": true },
        ]});
        assert_eq!(
            super::render(&v, false),
            "issues[2]{id,title,projects,labels,blocked}:\n  SHO-1,Fix rounding,SHO,\"\",false\n  SPOT-1,Bump proto,API|SHO,bug,true"
        );
    }

    #[test]
    fn nested_filters_flatten_to_pairs() {
        let v = json!({ "views": [{ "name": "mine", "filter": { "assignee": "claude", "status": "all" } }] });
        assert_eq!(
            super::render(&v, false),
            "views[1]{name,filter}:\n  mine,assignee=claude status=all"
        );
    }
}
