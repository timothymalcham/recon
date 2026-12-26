//! A client for `codex app-server`: JSON-RPC without the `jsonrpc` field, one
//! message per line, over the child's stdin and stdout.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

/// The first Codex release whose threads can be started with nothing in
/// them but what Recon supplies.
pub const MIN_VERSION: (u32, u32, u32) = (0, 179, 0);

/// A message the server started: a request we must answer, or a notification.
pub enum Incoming {
    Request { id: Value, method: String, params: Value },
    Notification { method: String, params: Value },
}

pub struct Client {
    child: Child,
    stdin: ChildStdin,
    rx: Receiver<String>,
    next_id: i64,
    /// Server messages that arrived while a `call` was waiting for its response.
    pending: VecDeque<Incoming>,
    log: Option<File>,
}

/// The newest working Codex on this machine. An app started from the Finder
/// has almost no `PATH`, and a machine can hold several installs of which
/// some no longer run, so every likely place is tried and asked its version.
pub fn find() -> Result<(PathBuf, (u32, u32, u32))> {
    let mut places: Vec<PathBuf> = Vec::new();
    // A named install is the only one that is run.
    let named = std::env::var_os("RECON_CODEX").filter(|v| !v.is_empty()).map(PathBuf::from);
    if let Some(given) = &named {
        places.push(given.clone());
    } else {
        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            places.push(home.join(".local/bin/codex"));
            places.push(home.join(".codex/packages/standalone/current/bin/codex"));
        }
        if let Some(path) = std::env::var_os("PATH") {
            places.extend(std::env::split_paths(&path).map(|dir| dir.join("codex")));
        }
        places.push(PathBuf::from("/opt/homebrew/bin/codex"));
        places.push(PathBuf::from("/usr/local/bin/codex"));
    }

    let mut best: Option<(PathBuf, (u32, u32, u32))> = None;
    let mut tried: Vec<PathBuf> = Vec::new();
    for place in places {
        if tried.contains(&place) || !place.exists() {
            continue;
        }
        tried.push(place.clone());
        if let Some(version) = version_of(&place)
            && best.as_ref().is_none_or(|b| version > b.1)
        {
            best = Some((place, version));
        }
    }
    match best {
        Some(found) if found.1 >= MIN_VERSION => Ok(found),
        Some((place, v)) => bail!(
            "Codex {}.{}.{} at {} is too old: Recon needs {}.{}.{} or later",
            v.0,
            v.1,
            v.2,
            place.display(),
            MIN_VERSION.0,
            MIN_VERSION.1,
            MIN_VERSION.2
        ),
        None => match named {
            Some(given) => bail!("RECON_CODEX names {}, and no Codex runs from there", given.display()),
            None => bail!("Codex is not installed, or none of its installs runs. Install it and sign in with `codex login`"),
        },
    }
}

fn version_of(codex: &Path) -> Option<(u32, u32, u32)> {
    let out = Command::new(codex).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    if !out.status.success() {
        return None;
    }
    parse_version(&String::from_utf8_lossy(&out.stdout))
}

/// "codex-cli 0.180.0" → (0, 180, 0).
pub fn parse_version(text: &str) -> Option<(u32, u32, u32)> {
    let number = text.split_whitespace().find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    let mut parts = number.split(['.', '-']).map(|p| p.parse::<u32>().ok());
    Some((parts.next()??, parts.next()??, parts.next()??))
}

impl Client {
    pub fn spawn(codex: &Path, raw_log: Option<&Path>) -> Result<Client> {
        let mut child = Command::new(codex)
            .arg("app-server")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .with_context(|| format!("could not start {}", codex.display()))?;
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let (tx, rx) = mpsc::channel();
        std::thread::Builder::new().name("recon-codex-out".into()).spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        })?;
        // Added to, not begun again: a server started after a failure
        // should not wipe the record of the failure.
        let log = raw_log.map(|path| std::fs::OpenOptions::new().create(true).append(true).open(path)).transpose()?;
        Ok(Client { child, stdin, rx, next_id: 1, pending: VecDeque::new(), log })
    }

    fn send(&mut self, msg: Value) -> Result<()> {
        let line = msg.to_string();
        if let Some(log) = &mut self.log {
            writeln!(log, "> {line}")?;
        }
        writeln!(self.stdin, "{line}")?;
        self.stdin.flush()?;
        Ok(())
    }

    /// Reads one message. Ok(None) when `deadline` passes first.
    fn read(&mut self, deadline: Instant) -> Result<Option<Value>> {
        let wait = deadline.saturating_duration_since(Instant::now());
        let line = match self.rx.recv_timeout(wait) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => bail!("Codex stopped before it had finished. Ask again to start it afresh"),
        };
        if let Some(log) = &mut self.log {
            writeln!(log, "< {line}")?;
        }
        Ok(Some(serde_json::from_str(&line).with_context(|| format!("not JSON: {line}"))?))
    }

    fn classify(msg: Value) -> Option<Incoming> {
        let method = msg.get("method")?.as_str()?.to_string();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        Some(match msg.get("id") {
            Some(id) => Incoming::Request { id: id.clone(), method, params },
            None => Incoming::Notification { method, params },
        })
    }

    /// Sends a request and waits for its result. Server messages that arrive
    /// meanwhile are queued for `next`.
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "id": id, "method": method, "params": params }))?;
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let msg = self.read(deadline)?.ok_or_else(|| anyhow!("{method}: no response in 120 s"))?;
            if msg.get("method").is_none() && msg.get("id").and_then(Value::as_i64) == Some(id) {
                if let Some(err) = msg.get("error") {
                    let text = err.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| err.to_string());
                    bail!("{method} failed: {text}");
                }
                return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
            }
            if let Some(incoming) = Self::classify(msg) {
                self.pending.push_back(incoming);
            }
        }
    }

    pub fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.send(json!({ "method": method, "params": params }))
    }

    pub fn respond(&mut self, id: Value, result: Value) -> Result<()> {
        self.send(json!({ "id": id, "result": result }))
    }

    pub fn respond_error(&mut self, id: Value, message: &str) -> Result<()> {
        self.send(json!({ "id": id, "error": { "code": -32601, "message": message } }))
    }

    /// The next request or notification from the server. Ok(None) at `deadline`.
    pub fn next(&mut self, deadline: Instant) -> Result<Option<Incoming>> {
        loop {
            if let Some(m) = self.pending.pop_front() {
                return Ok(Some(m));
            }
            match self.read(deadline)? {
                None => return Ok(None),
                Some(msg) => {
                    if let Some(incoming) = Self::classify(msg) {
                        return Ok(Some(incoming));
                    }
                }
            }
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_read_and_compared() {
        assert_eq!(parse_version("codex-cli 0.180.0\n"), Some((0, 180, 0)));
        assert_eq!(parse_version("codex-cli 0.179.0-beta.2"), Some((0, 179, 0)));
        assert_eq!(parse_version("no version here"), None);
        assert!((0, 180, 0) > MIN_VERSION && (0, 178, 9) < MIN_VERSION);
    }
}
