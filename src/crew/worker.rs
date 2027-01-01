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

use super::servers::{self, Server};
use super::Cancel;
use crate::mcp::settings::new_token;

/// What an agent may look at.
pub const READ_TOOLS: &[&str] = &["session_info", "get_tree", "get_properties", "get_source", "grep_scripts", "read_output", "screenshot", "frame_shot"];

/// Brings a file into the place, from the folder in [`FILES`] only. For agents
/// that can put files there: those with a server of the person's.
pub const IMPORT: &str = "import_asset";

/// Everything an agent may call. Nothing here saves or uploads files or
/// reaches Roblox, and only [`IMPORT`] opens any.
pub const AGENT_TOOLS: &[&str] = &[
    "session_info", "get_tree", "get_properties", "get_source", "grep_scripts", "read_output", "screenshot", "frame_shot",
    "run_luau", "set_properties", "set_source", "create_instance", "clone_instance", "delete_instances", "move_instance", "undo", "redo",
    "play", "stop", "send_input", "set_camera", IMPORT,
];

const WORKER: &str = "RUSTUDIO_CREW_WORKER";
const FILES: &str = "RUSTUDIO_CREW_FILES";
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

/// Where the crew's tools hand over files, in a task's folder.
pub fn files_folder(dir: &Path) -> PathBuf {
    dir.join("files")
}

/// An agent's call as it may run, or why it may not. The pictures' `path`
/// would write a file anywhere, so it is dropped.
pub fn agent_args(tool: &str, args: J) -> Result<J, String> {
    agent_args_in(tool, args, std::env::var_os(FILES).as_deref().map(Path::new))
}

fn agent_args_in(tool: &str, mut args: J, files: Option<&Path>) -> Result<J, String> {
    if !AGENT_TOOLS.contains(&tool) {
        return Err(format!("{tool} isn't available to agents"));
    }
    if tool == IMPORT {
        if let Some(f) = args.get("file").filter(|f| !f.is_null()) {
            let folder = files.and_then(|d| d.canonicalize().ok()).ok_or("There is no folder to import from")?;
            let file = Path::new(f.as_str().unwrap_or_default());
            let real = file.canonicalize().map_err(|e| format!("{}: {e}", file.display()))?;
            if !real.starts_with(&folder) {
                return Err(format!("Only files in {} can be imported: export it there", files.unwrap_or(&folder).display()));
            }
        }
    }
    if matches!(tool, "screenshot" | "frame_shot") {
        if let Some(a) = args.as_object_mut() {
            a.remove("path");
        }
    }
    Ok(args)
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
        let files = files_folder(dir);
        std::fs::create_dir_all(&files).map_err(|e| format!("{}: {e}", files.display()))?;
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
            .env(FILES, &files)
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

    /// The `--mcp-config` file that connects an agent to this editor and to
    /// `servers`.
    pub fn mcp_config(&self, servers: &[Server]) -> Result<PathBuf, String> {
        let file = self.dir.join("connect.json");
        let mut config = json!({ "mcpServers": { super::claude::SERVER: {
            "type": "http",
            "url": format!("http://127.0.0.1:{}/mcp", self.port),
            "headers": { "Authorization": format!("Bearer {}", self.token) },
        } } });
        servers::add_to(&mut config, servers);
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
            assert!(agent_args(t, json!({})).is_err(), "{t}");
        }
        assert_eq!(agent_args("screenshot", json!({ "path": "C:/x.png" })), Ok(json!({})));
        assert_eq!(agent_args("get_source", json!({ "path": "Workspace.A" })), Ok(json!({ "path": "Workspace.A" })));
        let mut list = json!({ "result": { "tools": crate::mcp::tools::list() } });
        keep_agent_tools(&mut list);
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), AGENT_TOOLS.len());
    }

    #[test]
    fn agents_import_from_their_folder_only() {
        let dir = std::env::temp_dir().join(format!("rodeo-crew-files-{}", std::process::id()));
        let files = files_folder(&dir);
        std::fs::create_dir_all(&files).unwrap();
        std::fs::write(files.join("in.glb"), b"x").unwrap();
        std::fs::write(dir.join("out.glb"), b"x").unwrap();
        let may = |f: PathBuf| agent_args_in(IMPORT, json!({ "file": f }), Some(&files)).is_ok();
        assert!(may(files.join("in.glb")));
        assert!(!may(dir.join("out.glb")));
        assert!(!may(files.join("..").join("out.glb")));
        assert!(!may(files.join("none.glb")));
        assert!(agent_args_in(IMPORT, json!({ "file": files.join("in.glb") }), None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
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
