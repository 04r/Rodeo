//! The person's own MCP servers (Blender and the like) that they let the crew
//! use: what Claude Code and the Claude desktop app have set up on this
//! computer. None is used until the person turns it on.
//!
//! These servers act on the person's real programs, not on the crew's copy of
//! the place. Connectors of the claude.ai account aren't here: they have no
//! settings on this computer.

use std::path::{Path, PathBuf};

use serde_json::{json, Map, Value as J};

use super::claude::SERVER;

#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    /// Its name in the agents' tool names.
    pub name: String,
    /// Its entry in an `--mcp-config` file.
    config: J,
}

/// Claude Code's own rule for a server's name in tool names.
fn tool_name(name: &str) -> String {
    let n: String = name.trim().chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
    if n == SERVER { format!("{n}_2") } else { n }
}

fn read(file: &Path) -> Option<J> {
    let text = std::fs::read_to_string(file).ok()?;
    serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()
}

/// The servers of an `mcpServers` object.
fn listed(v: &J) -> Vec<Server> {
    let all = v.get("mcpServers").and_then(|m| m.as_object());
    all.into_iter().flatten().filter(|(_, c)| c.get("command").is_some() || c.get("url").is_some()).map(|(n, c)| Server { name: tool_name(n), config: c.clone() }).collect()
}

/// The server of a desktop extension (its manifest.json and the person's
/// settings for it). None: turned off, or it needs something only the desktop
/// app knows.
fn extension(dir: &Path, manifest: &J, settings: &J) -> Option<Server> {
    if settings.get("isEnabled").and_then(|e| e.as_bool()) == Some(false) {
        return None;
    }
    let name = manifest.get("display_name").or(manifest.get("name"))?.as_str()?;
    let mut config = manifest.pointer("/server/mcp_config")?.clone();
    let os = if cfg!(windows) { "win32" } else if cfg!(target_os = "macos") { "darwin" } else { "linux" };
    let own = config.as_object_mut()?.remove("platform_overrides").and_then(|o| o.get(os).cloned());
    for (k, v) in own.as_ref().and_then(|o| o.as_object()).into_iter().flatten() {
        config[k.as_str()] = v.clone();
    }
    let dir = dir.to_string_lossy();
    let home = dirs::home_dir().unwrap_or_default();
    let fill = |t: &str| {
        let mut t = t.replace("${__dirname}", &dir).replace("${HOME}", &home.to_string_lossy()).replace("${/}", std::path::MAIN_SEPARATOR_STR);
        for (k, v) in settings.get("userConfig").and_then(|u| u.as_object()).into_iter().flatten() {
            let v = v.as_str().map_or_else(|| v.to_string(), String::from);
            t = t.replace(&format!("${{user_config.{k}}}"), &v);
        }
        // (a value that isn't there, or one the desktop app keeps encrypted)
        (!t.contains("${") && !t.contains("__encrypted__")).then_some(t)
    };
    let command = fill(config.get("command")?.as_str()?)?;
    let mut args = Vec::new();
    // The desktop app starts a `uv` extension in its own folder, as locked.
    let uv = manifest.pointer("/server/type").and_then(|t| t.as_str()) == Some("uv") && command == "uv";
    if uv {
        args.extend(["--directory".to_string(), dir.to_string()]);
    }
    for a in config.get("args").and_then(|a| a.as_array()).into_iter().flatten() {
        args.push(fill(a.as_str()?)?);
        if uv && a == "run" {
            args.push("--frozen".into());
        }
    }
    let mut env = Map::new();
    for (k, v) in config.get("env").and_then(|e| e.as_object()).into_iter().flatten() {
        env.insert(k.clone(), J::String(fill(v.as_str()?)?));
    }
    Some(Server { name: tool_name(name), config: json!({ "command": command, "args": args, "env": env }) })
}

/// Where the Claude desktop app keeps its settings.
fn desktop_folders() -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = dirs::config_dir().map(|c| c.join("Claude")).into_iter().collect();
    if let Some(local) = dirs::data_local_dir().filter(|_| cfg!(windows)) {
        let inside = |d: PathBuf| std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path());
        out.extend(inside(local.join("Claude-Data")));
        let packed = |p: &PathBuf| p.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("Claude_"));
        out.extend(inside(local.join("Packages")).filter(packed).map(|p| p.join("LocalCache").join("Roaming").join("Claude")));
    }
    out
}

/// Every server on this computer, Claude Code's first, each name once.
pub fn find() -> Vec<Server> {
    let code = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).or_else(dirs::home_dir);
    let mut out: Vec<Server> = code.and_then(|h| read(&h.join(".claude.json"))).map(|v| listed(&v)).unwrap_or_default();
    for d in desktop_folders() {
        out.extend(read(&d.join("claude_desktop_config.json")).map(|v| listed(&v)).unwrap_or_default());
        for e in std::fs::read_dir(d.join("Claude Extensions")).into_iter().flatten().flatten() {
            let Some(m) = read(&e.path().join("manifest.json")) else { continue };
            let settings = d.join("Claude Extensions Settings").join(format!("{}.json", e.file_name().to_string_lossy()));
            out.extend(extension(&e.path(), &m, &read(&settings).unwrap_or(J::Null)));
        }
    }
    let mut seen = std::collections::HashSet::new();
    out.retain(|s| seen.insert(s.name.to_ascii_lowercase()));
    out
}

/// Adds `servers` to the `mcpServers` of an `--mcp-config`.
pub fn add_to(config: &mut J, servers: &[Server]) {
    for s in servers {
        config["mcpServers"][s.name.as_str()] = s.config.clone();
    }
}

fn choice_file() -> PathBuf {
    rustudio_core::paths::config().join("rustudio").join("crew.json")
}

/// The names the person turned on.
pub fn chosen() -> Vec<String> {
    let v = read(&choice_file()).unwrap_or(J::Null);
    v.get("servers").and_then(|s| s.as_array()).into_iter().flatten().filter_map(|n| n.as_str().map(String::from)).collect()
}

pub fn keep_chosen(names: &[String]) -> Result<(), String> {
    let file = choice_file();
    if let Some(d) = file.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, json!({ "servers": names }).to_string()).map_err(|e| format!("{}: {e}", file.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn servers_are_read_from_settings() {
        let v = json!({ "mcpServers": { "my tool": { "command": "node", "args": ["a.js"] }, "web": { "type": "http", "url": "http://x/mcp" }, "broken": {}, "studio": { "command": "x" } } });
        let names: Vec<String> = listed(&v).into_iter().map(|s| s.name).collect();
        assert_eq!(names.len(), 3);
        assert!(["my_tool", "web", "studio_2"].iter().all(|n| names.iter().any(|m| m == n)), "{names:?}");
        let mut c = json!({ "mcpServers": { "studio": { "type": "http" } } });
        add_to(&mut c, &listed(&v));
        assert_eq!(c["mcpServers"].as_object().unwrap().len(), 4);
        assert_eq!(c["mcpServers"]["studio"]["type"], "http");
    }

    #[test]
    fn extensions_start_as_the_desktop_app_starts_them() {
        let dir = Path::new("X");
        // As the Blender extension 1.0.1 is.
        let blender = json!({ "name": "Blender", "server": { "type": "uv", "mcp_config": { "command": "uv", "args": ["run", "blender-mcp"] } } });
        let s = extension(dir, &blender, &json!({ "isEnabled": true })).unwrap();
        assert_eq!((s.name.as_str(), &s.config["args"]), ("Blender", &json!(["--directory", "X", "run", "--frozen", "blender-mcp"])));
        assert!(extension(dir, &blender, &json!({ "isEnabled": false })).is_none());
        let node = json!({ "name": "n", "server": { "type": "node", "mcp_config": { "command": "node", "args": ["${__dirname}/i.js"], "env": { "KEY": "${user_config.key}" } } } });
        let s = extension(dir, &node, &json!({ "userConfig": { "key": "v" } })).unwrap();
        assert_eq!(s.config, json!({ "command": "node", "args": ["X/i.js"], "env": { "KEY": "v" } }));
        assert!(extension(dir, &node, &J::Null).is_none(), "a missing setting");
    }
}
