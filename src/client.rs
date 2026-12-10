//! The CLI's and the Orca bridge's side of the HTTP API.

use std::{
    io::{BufRead, BufReader},
    path::Path,
};

use serde_json::Value;

#[derive(Clone)]
pub struct Client {
    base: String,
    token: String,
    agent: ureq::Agent,
}

impl Client {
    pub fn new(url: &str, token: Option<String>, home: &Path) -> Result<Self, String> {
        let token = match token {
            Some(t) => t,
            None => std::fs::read_to_string(home.join("token"))
                .map_err(|_| {
                    format!(
                        "no token: set SPOTS_TOKEN, or run `spots serve` once to create {}",
                        home.join("token").display()
                    )
                })?
                .trim()
                .to_owned(),
        };
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .into();
        Ok(Client {
            base: url.trim_end_matches('/').to_owned(),
            token,
            agent,
        })
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Calls `on_change` for each event on `/api/events`, until the stream ends or breaks.
    pub fn listen(&self, on_change: &mut dyn FnMut()) -> Result<(), String> {
        let res = self
            .agent
            .get(format!("{}/api/events", self.base))
            .header("authorization", format!("Bearer {}", self.token))
            .call()
            .map_err(|e| e.to_string())?;
        if !res.status().is_success() {
            return Err(format!("events: {}", res.status()));
        }
        for line in BufReader::new(res.into_body().into_reader()).lines() {
            if line.map_err(|e| e.to_string())?.starts_with("data:") {
                on_change();
            }
        }
        Ok(())
    }

    /// Sends one request; the API's `{"error": …}` becomes the Err message.
    pub fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Value, String> {
        let req = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}{path}", self.base))
            .header("authorization", format!("Bearer {}", self.token));
        let sent = match body {
            Some(b) => self.agent.run(
                req.header("content-type", "application/json")
                    .body(b.to_string())
                    .map_err(|e| e.to_string())?,
            ),
            None => self.agent.run(req.body(()).map_err(|e| e.to_string())?),
        };
        let mut res = sent.map_err(|e| {
            let down = matches!(e, ureq::Error::ConnectionFailed | ureq::Error::HostNotFound)
                || matches!(&e, ureq::Error::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused);
            match down {
                true => format!(
                    "can't reach Spots at {}; start it with `spots serve`, or set SPOTS_URL",
                    self.base
                ),
                // TLS and other failures: say what went wrong, it's rarely "not running".
                false => format!("can't talk to Spots at {} ({e})", self.base),
            }
        })?;
        let status = res.status();
        let text = res.body_mut().read_to_string().map_err(|e| e.to_string())?;
        if status.is_success() {
            return match text.as_str() {
                "" => Ok(Value::Null),
                _ => serde_json::from_str(&text).map_err(|e| e.to_string()),
            };
        }
        let msg = serde_json::from_str::<Value>(&text)
            .ok()
            .and_then(|v| v["error"].as_str().map(str::to_owned))
            .unwrap_or_else(|| {
                if text.is_empty() {
                    status.to_string()
                } else {
                    text
                }
            });
        Err(match status.as_u16() {
            401 => format!("{msg}: the token was refused (check SPOTS_TOKEN)"),
            _ => msg,
        })
    }
}

/// Encodes one URL path segment, or a query value.
pub fn seg(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                (b as char).to_string()
            }
            _ => format!("%{b:02X}"),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn seg_encodes_reserved() {
        assert_eq!(super::seg("ab-9_.~"), "ab-9_.~");
        assert_eq!(super::seg("my view/x&y"), "my%20view%2Fx%26y");
    }
}
