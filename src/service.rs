//! `spots service`: keeps the daemon running in the background, the way Orca's own daemon runs.
//! A launchd agent on macOS, a systemd user unit on Linux. Both start it at login and restart it.

use std::{
    fs,
    iter::once,
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use serde_json::{Value, json};

const LABEL: &str = "local.spots";

/// What the background daemon runs: `spots <args>` in `env`.
pub struct Daemon {
    pub exe: PathBuf,
    pub args: Vec<String>,
    /// SPOTS_HOME, PATH (so the Orca bridge finds `orca`) and the like. Never the token:
    /// unit files are readable by anyone on the machine, so the daemon reads `<home>/token`.
    pub env: Vec<(String, String)>,
    pub home: PathBuf,
}

const MACOS: bool = cfg!(target_os = "macos");

fn unit_path() -> Result<PathBuf, String> {
    let home = PathBuf::from(std::env::var_os("HOME").ok_or("HOME isn't set")?);
    Ok(if MACOS {
        home.join("Library/LaunchAgents")
            .join(format!("{LABEL}.plist"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map_or_else(|| home.join(".config"), PathBuf::from)
            .join("systemd/user/spots.service")
    })
}

fn launchd(d: &Daemon) -> String {
    let x = |s: &str| {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    };
    let args: String = once(d.exe.display().to_string())
        .chain(d.args.iter().cloned())
        .map(|a| format!("\n    <string>{}</string>", x(&a)))
        .collect();
    let env: String = d
        .env
        .iter()
        .map(|(k, v)| format!("\n    <key>{}</key><string>{}</string>", x(k), x(v)))
        .collect();
    let log = x(&d.home.join("spots.log").display().to_string());
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>{LABEL}</string>
  <key>ProgramArguments</key>
  <array>{args}
  </array>
  <key>EnvironmentVariables</key>
  <dict>{env}
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
  <key>StandardOutPath</key><string>{log}</string>
  <key>StandardErrorPath</key><string>{log}</string>
</dict>
</plist>
"#
    )
}

fn systemd(d: &Daemon) -> String {
    // Quoted so paths may hold spaces. systemd expands % everywhere and $ in ExecStart.
    let quote = |s: &str, dollar: bool| {
        let s = s
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('%', "%%");
        format!("\"{}\"", if dollar { s.replace('$', "$$") } else { s })
    };
    let exec: Vec<String> = once(d.exe.display().to_string())
        .chain(d.args.iter().cloned())
        .map(|a| quote(&a, true))
        .collect();
    let env: String = d
        .env
        .iter()
        .map(|(k, v)| format!("Environment={}\n", quote(&format!("{k}={v}"), false)))
        .collect();
    format!(
        "[Unit]\nDescription=Spots task tracker\nAfter=network-online.target\n\n\
         [Service]\nExecStart={}\n{env}Restart=on-failure\n\n\
         [Install]\nWantedBy=default.target\n",
        exec.join(" ")
    )
}

fn run(program: &str, args: &[&str]) -> Result<String, String> {
    let out = Command::new(program)
        .args(args)
        .output()
        .map_err(|e| format!("can't run {program}: {e}"))?;
    let text = |b: &[u8]| String::from_utf8_lossy(b).trim().to_owned();
    if out.status.success() {
        Ok(text(&out.stdout))
    } else {
        Err(format!(
            "`{program} {}` failed: {}",
            args.join(" "),
            text(&out.stderr)
        ))
    }
}

fn gui_domain() -> Result<String, String> {
    Ok(format!("gui/{}", run("id", &["-u"])?))
}

/// Installs (or reinstalls) the daemon and waits until it answers at `url`.
pub fn install(d: &Daemon, url: &str) -> Result<Value, String> {
    let path = unit_path()?;
    let fail = |e: std::io::Error| e.to_string();
    fs::create_dir_all(path.parent().unwrap_or(Path::new("/"))).map_err(fail)?;
    // launchd opens the log in here before the daemon could create it.
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&d.home)
        .map_err(fail)?;
    if MACOS {
        let domain = gui_domain()?;
        let _ = run("launchctl", &["bootout", &format!("{domain}/{LABEL}")]); // not loaded is fine
        fs::write(&path, launchd(d)).map_err(fail)?;
        let plist = path.display().to_string();
        // Right after a bootout, launchd can refuse for a moment.
        run("launchctl", &["bootstrap", &domain, &plist]).or_else(|_| {
            thread::sleep(Duration::from_secs(1));
            run("launchctl", &["bootstrap", &domain, &plist])
        })?;
    } else {
        fs::write(&path, systemd(d)).map_err(fail)?;
        run("systemctl", &["--user", "daemon-reload"])?;
        run("systemctl", &["--user", "enable", "spots.service"])?;
        run("systemctl", &["--user", "restart", "spots.service"])?;
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while !answers(url) {
        if Instant::now() > deadline {
            return Err(format!(
                "the daemon was installed but isn't answering at {url}; see {}",
                logs(&d.home)
            ));
        }
        thread::sleep(Duration::from_millis(200));
    }
    let mut s = status(url, &d.home);
    // A systemd user service stops at logout unless the user lingers; servers want it to stay.
    if !MACOS
        && let Ok(user) = std::env::var("USER")
        && run(
            "loginctl",
            &["show-user", &user, "--property=Linger", "--value"],
        )
        .as_deref()
            == Ok("no")
    {
        s["note"] = format!(
            "it stops when you log out; to keep it running, run: sudo loginctl enable-linger {user}"
        )
        .into();
    }
    Ok(s)
}

pub fn uninstall() -> Result<Value, String> {
    let path = unit_path()?;
    if MACOS {
        let _ = run(
            "launchctl",
            &["bootout", &format!("{}/{LABEL}", gui_domain()?)],
        );
    } else {
        let _ = run(
            "systemctl",
            &["--user", "disable", "--now", "spots.service"],
        );
    }
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err("the Spots service isn't installed".into());
        }
        Err(e) => return Err(e.to_string()),
    }
    if !MACOS {
        let _ = run("systemctl", &["--user", "daemon-reload"]);
    }
    Ok(json!({ "uninstalled": path.display().to_string() }))
}

/// Whether the service is installed, and whether a daemon answers at `url`.
pub fn status(url: &str, home: &Path) -> Value {
    let path = unit_path().ok().filter(|p| p.exists());
    json!({
        "installed": path.map(|p| p.display().to_string()),
        "running": answers(url),
        "url": url,
        "logs": logs(home),
    })
}

fn logs(home: &Path) -> String {
    if MACOS {
        home.join("spots.log").display().to_string()
    } else {
        "journalctl --user -u spots".into()
    }
}

fn answers(url: &str) -> bool {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(2)))
        .build()
        .into();
    agent
        .get(format!("{}/healthz", url.trim_end_matches('/')))
        .call()
        .is_ok_and(|r| r.status().is_success())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn daemon() -> Daemon {
        Daemon {
            exe: "/Users/me/My Tools/spots".into(),
            args: vec!["serve".into(), "--port".into(), "7777".into()],
            env: vec![
                ("SPOTS_HOME".into(), "/Users/me/.spots".into()),
                ("PATH".into(), "/usr/local/bin:/opt/R&D/bin".into()),
            ],
            home: "/Users/me/.spots".into(),
        }
    }

    #[test]
    fn launchd_plist_escapes_and_keeps_paths_whole() {
        let plist = launchd(&daemon());
        assert!(
            plist.contains("<string>/Users/me/My Tools/spots</string>\n    <string>serve</string>")
        );
        assert!(plist.contains("<key>PATH</key><string>/usr/local/bin:/opt/R&amp;D/bin</string>"));
        assert!(
            plist.contains(
                "<key>StandardErrorPath</key><string>/Users/me/.spots/spots.log</string>"
            )
        );
        assert!(plist.contains("<key>Label</key><string>local.spots</string>"));
    }

    #[test]
    fn systemd_unit_quotes_and_escapes_specifiers() {
        let mut d = daemon();
        d.args.push("--public-host=50%$off".into());
        let unit = systemd(&d);
        assert!(
            unit.contains(
                "ExecStart=\"/Users/me/My Tools/spots\" \"serve\" \"--port\" \"7777\" \"--public-host=50%%$$off\"\n"
            ),
            "{unit}"
        );
        assert!(unit.contains("Environment=\"PATH=/usr/local/bin:/opt/R&D/bin\"\n"));
        assert!(unit.contains("WantedBy=default.target"));
    }
}
