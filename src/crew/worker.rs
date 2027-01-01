//! An agent's own editor: another rustudio process without a window, open on
//! a copy of the place, that the agent reaches over MCP.
//!
//! It is not the person's editor: no Roblox account, no plugins, its own
//! settings folder, and only the tools in [`AGENT_TOOLS`] for the agent. It
//! ends with the editor that started it, however that one ends.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value as J};

use super::Cancel;
use crate::mcp::settings::new_token;

/// What an agent may look at.
pub const READ_TOOLS: &[&str] = &["session_info", "get_tree", "get_properties", "get_source", "grep_scripts", "read_output", "screenshot", "frame_shot"];

/// Everything an agent may call. Nothing here opens, saves or uploads files,
/// or reaches Roblox.
pub const AGENT_TOOLS: &[&str] = &[
    "session_info", "get_tree", "get_properties", "get_source", "grep_scripts", "read_output", "screenshot", "frame_shot",
    "run_luau", "set_properties", "set_source", "create_instance", "clone_instance", "delete_instances", "move_instance", "undo", "redo",
    "play", "stop", "send_input", "set_camera",
];

const WORKER: &str = "RUSTUDIO_CREW_WORKER";
const START_TIMEOUT: Duration = Duration::from_secs(120);

/// In an agent's editor: the key of the editor that started it. Requests
/// without it get [`AGENT_TOOLS`] only.
pub fn worker_key() -> Option<&'static str> {
    static KEY: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    KEY.get_or_init(|| std::env::var(WORKER).ok().filter(|k| !k.is_empty())).as_deref()
}

/// At start: an agent's editor ends when its starter's end of stdin closes.
pub fn follow_starter() {
    if worker_key().is_none() {
        return;
    }
    let _ = std::thread::Builder::new().name("crew starter".into()).spawn(|| {
        let mut sink = [0u8; 64];
        while std::io::stdin().read(&mut sink).is_ok_and(|n| n > 0) {}
        std::process::exit(0);
    });
}

/// An agent's call as it may run: None when the tool isn't for agents. The
/// pictures' `path` would write a file anywhere, so it is dropped.
pub fn agent_args(tool: &str, mut args: J) -> Option<J> {
    if !AGENT_TOOLS.contains(&tool) {
        return None;
    }
    if matches!(tool, "screenshot" | "frame_shot") {
        if let Some(a) = args.as_object_mut() {
            a.remove("path");
        }
    }
    Some(args)
}

/// Leaves the tools for agents in a `tools/list` answer.
pub fn keep_agent_tools(response: &mut J) {
    if let Some(tools) = response.pointer_mut("/result/tools").and_then(|t| t.as_array_mut()) {
        tools.retain(|t| t.get("name").and_then(|n| n.as_str()).is_some_and(|n| AGENT_TOOLS.contains(&n)));
    }
}

#[derive(Debug, Default)]
pub struct Answer {
    pub text: String,
    pub image: Option<Vec<u8>>,
}

pub struct Worker {
    child: Mutex<Child>,
    port: u16,
    token: String,
    key: String,
    pub dir: PathBuf,
}

/// Hides the console window a console program would open on Windows.
pub fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd
}

impl Worker {
    /// Opens `place` in a new editor, drawn with `graphics` (WGPU_BACKEND),
    /// and waits until it is loaded.
    pub fn start(place: &Path, dir: &Path, graphics: Option<&str>, cancel: &Cancel) -> Result<Worker, String> {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let port = std::net::TcpListener::bind(("127.0.0.1", 0)).and_then(|l| l.local_addr()).map_err(|e| e.to_string())?.port();
        let (token, key) = (new_token(), new_token());
        let log = std::fs::File::create(dir.join("editor.log")).map_err(|e| e.to_string())?;
        let log2 = log.try_clone().map_err(|e| e.to_string())?;
        let mut cmd = Command::new(exe);
        cmd.arg(place)
            .args(["--headless", "--no-ui", "--no-plugins", "--no-addons", "--window", "960x540"])
            .env("RUSTUDIO_MCP", port.to_string())
            .env("RUSTUDIO_MCP_TOKEN", &token)
            .env("RUSTUDIO_MCP_SETTINGS", dir.join("mcp.json"))
            .env("RUSTUDIO_MCP_SESSIONS", dir.join("sessions"))
            .env("RUSTUDIO_NO_SESSION", "1")
            .env("RUSTUDIO_HEADLESS_HZ", "30")
            .env(WORKER, &key)
            .stdin(Stdio::piped())
            .stdout(log)
            .stderr(log2);
        if let Some(g) = graphics {
            cmd.env("WGPU_BACKEND", g);
        }
        let child = quiet(&mut cmd).spawn().map_err(|e| format!("The agent's editor didn't start: {e}"))?;
        let w = Worker { child: Mutex::new(child), port, token, key, dir: dir.to_path_buf() };
        let since = Instant::now();
        loop {
            if cancel.is_set() {
                return Err("Stopped".into());
            }
            if let Ok(Some(status)) = w.child.lock().unwrap().try_wait() {
                return Err(format!("The agent's editor ended while starting ({status}); see {}", dir.join("editor.log").display()));
            }
            if let Ok(a) = w.call("session_info", json!({}), Duration::from_secs(10)) {
                let info: J = serde_json::from_str(&a.text).unwrap_or(J::Null);
                if info.get("loading").and_then(|l| l.as_bool()) == Some(false) {
                    return Ok(w);
                }
            }
            if since.elapsed() > START_TIMEOUT {
                return Err(format!("The agent's editor didn't open the place within {} seconds", START_TIMEOUT.as_secs()));
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }

    /// A tool call with every tool allowed (this editor's own, not an agent's).
    pub fn call(&self, tool: &str, args: J, limit: Duration) -> Result<Answer, String> {
        let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": tool, "arguments": args } }).to_string();
        let io = |e: std::io::Error| format!("The agent's editor didn't answer: {e}");
        let mut s = TcpStream::connect_timeout(&([127, 0, 0, 1], self.port).into(), Duration::from_secs(2)).map_err(io)?;
        s.set_read_timeout(Some(limit)).map_err(io)?;
        write!(
            s,
            "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {}\r\nX-Crew-Key: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.token,
            self.key,
            body.len()
        )
        .map_err(io)?;
        let mut raw = Vec::new();
        s.read_to_end(&mut raw).map_err(io)?;
        parse_answer(&raw)
    }

    /// Writes the editor's place as it is now to `file`.
    pub fn save(&self, file: &Path) -> Result<(), String> {
        self.call("save_place", json!({ "file": file, "copy": true }), Duration::from_secs(120)).map(|_| ())
    }

    /// The `--mcp-config` file that connects an agent to this editor.
    pub fn mcp_config(&self) -> Result<PathBuf, String> {
        let file = self.dir.join("connect.json");
        let config = json!({ "mcpServers": { super::claude::SERVER: {
            "type": "http",
            "url": format!("http://127.0.0.1:{}/mcp", self.port),
            "headers": { "Authorization": format!("Bearer {}", self.token) },
        } } });
        std::fs::write(&file, config.to_string()).map_err(|e| e.to_string())?;
        Ok(file)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
        let _ = std::fs::remove_file(self.dir.join("connect.json"));
    }
}

fn parse_answer(raw: &[u8]) -> Result<Answer, String> {
    let at = raw.windows(4).position(|w| w == b"\r\n\r\n").ok_or("The agent's editor sent no answer")?;
    let (head, body) = (String::from_utf8_lossy(&raw[..at]), &raw[at + 4..]);
    let status = head.split_whitespace().nth(1).unwrap_or("?");
    if status != "200" {
        return Err(format!("The agent's editor answered {status}"));
    }
    let v: J = serde_json::from_slice(body).map_err(|e| format!("The agent's editor sent a broken answer: {e}"))?;
    if let Some(e) = v.pointer("/error/message").and_then(|m| m.as_str()) {
        return Err(e.to_string());
    }
    let mut out = Answer::default();
    for part in v.pointer("/result/content").and_then(|c| c.as_array()).into_iter().flatten() {
        if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
            out.text.push_str(t);
        } else if let Some(d) = part.get("data").and_then(|d| d.as_str()) {
            out.image = rustudio_core::asset_import::decode_base64(d);
        }
    }
    if v.pointer("/result/isError").and_then(|e| e.as_bool()) == Some(true) {
        return Err(out.text);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agents_get_no_tool_that_touches_files_or_roblox() {
        for t in AGENT_TOOLS {
            assert!(crate::mcp::tools::find(t).is_some(), "{t} is no tool");
        }
        assert!(READ_TOOLS.iter().all(|t| AGENT_TOOLS.contains(t)));
        for t in ["save_place", "open_place", "upload_asset", "load_plugin", "insert_model", "record_view", "apply_project", "ui_action", "nope"] {
            assert!(agent_args(t, json!({})).is_none(), "{t}");
        }
        assert_eq!(agent_args("screenshot", json!({ "path": "C:/x.png" })), Some(json!({})));
        assert_eq!(agent_args("get_source", json!({ "path": "Workspace.A" })), Some(json!({ "path": "Workspace.A" })));
        let mut list = json!({ "result": { "tools": crate::mcp::tools::list() } });
        keep_agent_tools(&mut list);
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), AGENT_TOOLS.len());
    }

    #[test]
    fn answers_are_read() {
        let http = |status: &str, v: J| format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\n\r\n{v}").into_bytes();
        let a = parse_answer(&http("200 OK", json!({ "result": { "content": [{ "type": "text", "text": "hi" }, { "type": "image", "data": "Zm9v" }], "isError": false } }))).unwrap();
        assert_eq!((a.text.as_str(), a.image.as_deref()), ("hi", Some(&b"foo"[..])));
        assert_eq!(parse_answer(&http("200 OK", json!({ "result": { "content": [{ "text": "no such" }], "isError": true } }))).unwrap_err(), "no such");
        assert!(parse_answer(&http("401 Unauthorized", json!({}))).unwrap_err().contains("401"));
        assert!(parse_answer(b"").is_err());
    }
}
