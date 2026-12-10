mod db;
mod server;

use std::{
    error::Error,
    fs, io,
    io::Write,
    net::{IpAddr, SocketAddr},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Arc, Mutex},
};

use clap::{Parser, Subcommand};

#[derive(Parser)]
#[command(
    name = "spots",
    version,
    about = "Self-hosted task tracker for you and your agents"
)]
struct Cli {
    /// Data directory: database and token. Defaults to ~/.spots
    #[arg(long, env = "SPOTS_HOME", global = true)]
    home: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Run the Spots daemon in the foreground
    Serve {
        #[arg(long, env = "SPOTS_PORT", default_value_t = 7777)]
        port: u16,
        /// Address to listen on. Anything but loopback needs TLS in front (see README)
        #[arg(long, env = "SPOTS_BIND", default_value = "127.0.0.1")]
        bind: IpAddr,
        /// Hostname to accept besides localhost, e.g. spots.example.com
        #[arg(long, env = "SPOTS_PUBLIC_HOST")]
        public_host: Option<String>,
        /// Access token. Defaults to the one in <home>/token, created on first run
        #[arg(long, env = "SPOTS_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },
    /// Open the board in your browser, already signed in
    Open {
        #[arg(long, env = "SPOTS_URL", default_value = "http://127.0.0.1:7777")]
        url: String,
        #[arg(long, env = "SPOTS_TOKEN", hide_env_values = true)]
        token: Option<String>,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let cli = Cli::parse();
    let home = cli.home.unwrap_or_else(default_home);
    let result = match cli.cmd {
        Cmd::Serve {
            port,
            bind,
            public_host,
            token,
        } => serve(&home, SocketAddr::new(bind, port), public_host, token).await,
        Cmd::Open { url, token } => open(&home, &url, token),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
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

    let state = Arc::new(server::AppState {
        token,
        public_host,
        db: Mutex::new(db::open(&home.join("spots.db"))?),
    });
    let listener = tokio::net::TcpListener::bind(addr).await?;
    println!("spots listening on http://{addr}");
    axum::serve(listener, server::router(state))
        .with_graceful_shutdown(async {
            tokio::signal::ctrl_c().await.ok();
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
    let link = format!("{url}/auth?token={}", percent_encode(&token));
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

fn percent_encode(s: &str) -> String {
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

    #[test]
    fn percent_encodes_reserved() {
        assert_eq!(percent_encode("ab-9_.~"), "ab-9_.~");
        assert_eq!(percent_encode("a b&c=d"), "a%20b%26c%3Dd");
    }
}
