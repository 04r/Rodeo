//! Runs the person's own Claude Code (`claude -p`) as an agent. It gets no
//! tools of its own (no shell, no files, no web) and none of the person's
//! settings: only the agent editor's tools it is given, and the servers the
//! person turned on for the crew (servers.rs).

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde_json::Value as J;

use super::worker::quiet;
use super::Cancel;

/// The agent editor's name in the agent's tool names.
pub const SERVER: &str = "studio";

const ANSWER: &str = "StructuredOutput";

/// A tool's error as one short line for the person.
fn failure(t: &str) -> String {
    let t = t.trim();
    // "Permission to use mcp__studio__run_luau has been denied because …", with advice for the agent
    if let Some((tool, _)) = t.strip_prefix("Permission to use ").and_then(|t| t.split_once(" has been denied")) {
        return format!("Wanted to use {}, which isn't allowed in this step", tool.rsplit("__").next().unwrap_or(tool));
    }
    let line = t.lines().next().unwrap_or_default();
    match line.char_indices().nth(240) {
        Some((end, _)) => format!("{}…", &line[..end]),
        None => line.to_string(),
    }
}

/// Runs another program in Claude Code's place (tests).
const EXE: &str = "RODEO_CLAUDE";

pub struct Ask<'a> {
    pub prompt: &'a str,
    pub system: &'a str,
    pub tools: &'a [&'a str],
    /// Servers of the person's, in `mcp` too, with all their tools.
    pub servers: &'a [super::servers::Server],
    /// The answer as JSON of this shape.
    pub schema: Option<&'a str>,
    /// Continue this conversation.
    pub resume: Option<&'a str>,
    pub model: Option<&'a str>,
    pub mcp: &'a Path,
    pub dir: &'a Path,
}

/// What it does, as it does it.
#[derive(Debug, PartialEq)]
pub enum Said {
    Text(String),
    Tool(String, J),
    ToolFailed(String),
}

#[derive(Debug, Default, PartialEq)]
pub struct Answer {
    pub text: String,
    pub json: Option<J>,
    pub session: String,
    /// At API prices, in dollars.
    pub cost: f64,
}

#[derive(Debug, PartialEq)]
pub enum Fail {
    Stopped,
    SignedOut,
    Other(String),
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Status {
    #[default]
    Unknown,
    Missing,
    SignedOut,
    /// Ready; the plan it is signed in with, when it says.
    Ready(String),
}

pub fn find() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os(EXE) {
        return Some(PathBuf::from(p));
    }
    let names: &[&str] = if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] };
    let home = dirs::home_dir().map(|h| h.join(".local").join("bin"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    let dirs: Vec<PathBuf> = home.into_iter().chain(std::env::split_paths(&path)).collect();
    names.iter().find_map(|n| dirs.iter().map(|d| d.join(n)).find(|f| f.is_file()))
}

/// Claude Code as the person would start it from a terminal: without what a
/// Claude Code session that started this editor left in the environment.
fn command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    if std::env::var_os("CLAUDECODE").is_some() {
        for (k, _) in std::env::vars_os() {
            let k = k.to_string_lossy().into_owned();
            if (k.starts_with("CLAUDE") && k != "CLAUDE_CONFIG_DIR") || k == "AI_AGENT" || k == "ANTHROPIC_BASE_URL" {
                cmd.env_remove(&k);
            }
        }
    }
    quiet(&mut cmd);
    cmd
}

/// Whether Claude Code is there and signed in (asks it: takes a moment).
pub fn status() -> Status {
    let Some(exe) = find() else { return Status::Missing };
    let Ok(out) = command(&exe).args(["auth", "status"]).stdin(Stdio::null()).output() else { return Status::Missing };
    parse_status(&String::from_utf8_lossy(&out.stdout))
}

/// Opens Claude Code's own sign-in in a terminal window.
pub fn sign_in() -> Result<std::process::Child, String> {
    let exe = find().ok_or("Claude Code isn't installed")?;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x10;
        command(&exe).args(["auth", "login"]).creation_flags(CREATE_NEW_CONSOLE).spawn().map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        let _ = exe;
        Err("Run `claude auth login` in a terminal".into())
    }
}

fn parse_status(text: &str) -> Status {
    let v: J = serde_json::from_str(text.trim()).unwrap_or(J::Null);
    match v.get("loggedIn").and_then(|l| l.as_bool()) {
        Some(true) => {
            let get = |k: &str| v.get(k).and_then(|s| s.as_str());
            Status::Ready(get("subscriptionType").or(get("authMethod")).unwrap_or_default().to_string())
        }
        Some(false) => Status::SignedOut,
        // An older Claude Code without `auth status`: the first run tells.
        None => Status::Ready(String::new()),
    }
}

pub fn run(exe: &Path, ask: &Ask, cancel: &Cancel, said: &mut dyn FnMut(Said)) -> Result<Answer, Fail> {
    let other = |e: String| Fail::Other(e);
    let system = ask.dir.join("system.txt");
    std::fs::write(&system, ask.system).map_err(|e| other(e.to_string()))?;
    let err_file = ask.dir.join("claude.log");
    let err = std::fs::File::create(&err_file).map_err(|e| other(e.to_string()))?;
    // (StructuredOutput is how it hands in an answer of a given shape)
    let answer = ask.schema.map(|_| ANSWER.to_string());
    let allowed: Vec<String> = ask.tools.iter().map(|t| format!("mcp__{SERVER}__{t}")).chain(ask.servers.iter().map(|s| format!("mcp__{}", s.name))).chain(answer).collect();
    let hidden: Vec<String> = super::worker::AGENT_TOOLS.iter().filter(|t| !ask.tools.contains(t)).map(|t| format!("mcp__{SERVER}__{t}")).collect();
    let mut cmd = command(exe);
    cmd.current_dir(ask.dir)
        .args(["-p", "--output-format", "stream-json", "--verbose", "--strict-mcp-config", "--disable-slash-commands"])
        .args(["--permission-mode", "dontAsk", "--setting-sources", "", "--tools", ""])
        .arg("--mcp-config")
        .arg(ask.mcp)
        .arg("--system-prompt-file")
        .arg(&system)
        .arg("--allowedTools")
        .arg(allowed.join(","))
        // (so that an agent doesn't even see what it may not use)
        .arg("--disallowedTools")
        .arg(hidden.join(","))
        // (every tool listed at once: there is no tool search without tools)
        .env("ENABLE_TOOL_SEARCH", "false")
        // (a server may have to unpack itself first)
        .env("MCP_TIMEOUT", "60000");
    if let Some(s) = ask.schema {
        cmd.args(["--json-schema", s]);
    }
    if let Some(r) = ask.resume {
        cmd.args(["--resume", r]);
    }
    if let Some(m) = ask.model {
        cmd.args(["--model", m]);
    }
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(err);
    let mut child = cmd.spawn().map_err(|e| other(format!("Claude Code didn't start: {e}")))?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    if !cancel.hold(child) {
        return Err(Fail::Stopped);
    }
    if let Some(mut i) = stdin {
        let _ = i.write_all(ask.prompt.as_bytes());
    }
    let mut end = None;
    for line in stdout.into_iter().flat_map(|o| BufReader::new(o).lines()).map_while(Result::ok) {
        let Ok(v) = serde_json::from_str::<J>(&line) else { continue };
        if let Some(r) = read_event(&v, said) {
            end = Some(r);
        }
    }
    cancel.release();
    if cancel.is_set() {
        return Err(Fail::Stopped);
    }
    end.unwrap_or_else(|| {
        let log = std::fs::read_to_string(&err_file).unwrap_or_default();
        let last = log.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("no message");
        Err(if signed_out(&log) { Fail::SignedOut } else { Fail::Other(format!("Claude Code ended early: {last}")) })
    })
}

fn signed_out(text: &str) -> bool {
    ["/login", "Not logged in", "Invalid API key", "authentication_failed", "OAuth token has expired"].iter().any(|s| text.contains(s))
}

/// One line of its output. Some: it is done.
fn read_event(v: &J, said: &mut dyn FnMut(Said)) -> Option<Result<Answer, Fail>> {
    let text = |v: &J, k: &str| v.get(k).and_then(|s| s.as_str()).unwrap_or_default().to_string();
    let parts = || v.pointer("/message/content").and_then(|c| c.as_array()).into_iter().flatten();
    match v.get("type").and_then(|t| t.as_str())? {
        "system" if text(v, "subtype") == "init" => {
            for s in v.get("mcp_servers").and_then(|s| s.as_array()).into_iter().flatten() {
                match text(s, "status").as_str() {
                    "failed" => said(Said::ToolFailed(format!("{} didn't start", text(s, "name")))),
                    "needs-auth" => said(Said::ToolFailed(format!("{} needs you to sign in to it in Claude Code first", text(s, "name")))),
                    _ => {}
                }
            }
            None
        }
        "assistant" => {
            for p in parts() {
                match p.get("type").and_then(|t| t.as_str()) {
                    Some("text") => said(Said::Text(text(p, "text"))),
                    Some("tool_use") if text(p, "name") != ANSWER => {
                        let name = text(p, "name");
                        let name = name.strip_prefix(&format!("mcp__{SERVER}__")).unwrap_or(&name).to_string();
                        said(Said::Tool(name, p.get("input").cloned().unwrap_or(J::Null)));
                    }
                    _ => {}
                }
            }
            None
        }
        "user" => {
            for p in parts().filter(|p| p.get("is_error").and_then(|e| e.as_bool()) == Some(true)) {
                let c = p.get("content");
                let t = c.and_then(|c| c.as_str()).or_else(|| c.and_then(|c| c.pointer("/0/text")).and_then(|t| t.as_str()));
                said(Said::ToolFailed(failure(t.unwrap_or("failed"))));
            }
            None
        }
        "result" => {
            let result = text(v, "result");
            let failed = v.get("is_error").and_then(|e| e.as_bool()) == Some(true) || v.get("subtype").and_then(|s| s.as_str()).is_some_and(|s| s != "success");
            if failed {
                let why = if result.is_empty() { text(v, "subtype") } else { result };
                return Some(Err(if signed_out(&why) { Fail::SignedOut } else { Fail::Other(why) }));
            }
            let json = v.get("structured_output").filter(|s| !s.is_null()).cloned().or_else(|| json_in(&result));
            Some(Ok(Answer { json, text: result, session: text(v, "session_id"), cost: v.get("total_cost_usd").and_then(|c| c.as_f64()).unwrap_or(0.0) }))
        }
        _ => None,
    }
}

/// The JSON object in an answer that has words or a code fence round it.
fn json_in(text: &str) -> Option<J> {
    let (a, b) = (text.find('{')?, text.rfind('}')?);
    serde_json::from_str(text.get(a..=b)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_what_it_says_and_does() {
        let mut all = Vec::new();
        let mut said = |s| all.push(s);
        assert!(read_event(&json!({ "type": "system", "subtype": "init", "session_id": "s", "mcp_servers": [{ "name": "studio", "status": "connected" }, { "name": "Blender", "status": "failed" }] }), &mut said).is_none());
        let a = json!({ "type": "assistant", "message": { "content": [
            { "type": "text", "text": "Looking" },
            { "type": "tool_use", "name": "mcp__studio__get_tree", "input": { "path": "Workspace" } } ] } });
        assert!(read_event(&a, &mut said).is_none());
        let u = json!({ "type": "user", "message": { "content": [{ "type": "tool_result", "is_error": true, "content": [{ "type": "text", "text": "no such path" }] }] } });
        assert!(read_event(&u, &mut said).is_none());
        let r = json!({ "type": "result", "subtype": "success", "is_error": false, "result": "ok {\"a\": 1}", "session_id": "s1", "total_cost_usd": 0.25 });
        let end = read_event(&r, &mut said).unwrap().unwrap();
        assert_eq!(end, Answer { text: "ok {\"a\": 1}".into(), json: Some(json!({ "a": 1 })), session: "s1".into(), cost: 0.25 });
        assert_eq!(all, [Said::ToolFailed("Blender didn't start".into()), Said::Text("Looking".into()), Said::Tool("get_tree".into(), json!({ "path": "Workspace" })), Said::ToolFailed("no such path".into())]);
    }

    #[test]
    fn structured_output_comes_first_and_failures_are_told_apart() {
        let mut said = |_| {};
        let r = json!({ "type": "result", "subtype": "success", "result": "{\"a\": 1}", "structured_output": { "a": 2 } });
        assert_eq!(read_event(&r, &mut said).unwrap().unwrap().json, Some(json!({ "a": 2 })));
        let r = json!({ "type": "result", "subtype": "success", "is_error": true, "result": "Not logged in · Please run /login" });
        assert_eq!(read_event(&r, &mut said), Some(Err(Fail::SignedOut)));
        let r = json!({ "type": "result", "subtype": "error_max_turns", "is_error": false });
        assert_eq!(read_event(&r, &mut said), Some(Err(Fail::Other("error_max_turns".into()))));
    }

    #[test]
    fn tool_errors_are_told_shortly() {
        assert_eq!(failure("Permission to use mcp__studio__run_luau has been denied because Claude Code is running in don't ask mode. IMPORTANT: You *may*"), "Wanted to use run_luau, which isn't allowed in this step");
        assert_eq!(failure("no such path\nmore"), "no such path");
        assert_eq!(failure(&"é".repeat(300)).chars().count(), 241);
    }

    #[test]
    fn status_is_read() {
        assert_eq!(parse_status("{\"loggedIn\": false, \"authMethod\": \"none\"}"), Status::SignedOut);
        assert_eq!(parse_status("{\"loggedIn\": true, \"subscriptionType\": \"max\"}"), Status::Ready("max".into()));
        assert_eq!(parse_status("error: unknown command"), Status::Ready(String::new()));
    }
}
