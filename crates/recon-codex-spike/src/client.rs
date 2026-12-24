//! A minimal client for `codex app-server`: JSON-RPC without the `jsonrpc`
//! field, one message per line, over the child's stdin and stdout.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::{Value, json};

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
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if tx.send(line).is_err() {
                    break;
                }
            }
        });
        let log = raw_log.map(File::create).transpose()?;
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
            Err(RecvTimeoutError::Disconnected) => bail!("codex app-server closed its output"),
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
                    bail!("{method} failed: {err}");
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
