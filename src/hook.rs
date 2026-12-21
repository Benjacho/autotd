//! The Claude Code session-start hook: with it, every new session begins with `td context`, so an
//! agent knows where the work stands without having to ask.

use anyhow::{bail, Context, Result};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Marks the hook as td's, so it can be found again and removed.
const MARK: &str = "# td session context";

pub fn settings_path() -> PathBuf {
    dirs::home_dir().unwrap_or_default().join(".claude/settings.json")
}

/// The command the hook runs: this very binary, wherever it is installed.
pub fn command() -> Result<String> {
    let exe = std::env::current_exe()?;
    let path = if cfg!(windows) {
        exe.to_string_lossy().replace('\\', "/")
    } else {
        exe.to_string_lossy().replace('\'', "'\\''")
    };
    Ok(format!("'{path}' context {MARK}"))
}

fn read(path: &Path) -> Result<Value> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(json!({})),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let v: Value = serde_json::from_str(&text).with_context(|| format!("{} is not valid JSON; it was left as it is", path.display()))?;
    if !v.is_object() {
        bail!("{} does not hold settings; it was left as it is", path.display());
    }
    Ok(v)
}

fn is_ours(entry: &Value) -> bool {
    entry["hooks"].as_array().is_some_and(|hs| hs.iter().any(|h| h["command"].as_str().is_some_and(|c| c.ends_with(MARK))))
}

pub fn installed_at(path: &Path) -> bool {
    read(path).ok().is_some_and(|v| v["hooks"]["SessionStart"].as_array().is_some_and(|a| a.iter().any(is_ours)))
}

fn write(path: &Path, v: &Value) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    std::fs::write(path, format!("{}\n", serde_json::to_string_pretty(v)?)).with_context(|| format!("writing {}", path.display()))
}

/// Add the hook to the settings file at `path`, keeping everything else in it. Installing twice leaves one.
pub fn install_at(path: &Path, command: &str) -> Result<()> {
    let mut v = read(path)?;
    // the settings as they were, kept once, next to the file
    let backup = path.with_extension("json.before-td");
    if path.exists() && !backup.exists() {
        std::fs::copy(path, &backup)?;
    }
    let hooks = v.as_object_mut().unwrap().entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else { bail!("the 'hooks' setting in {} is not a group of hooks; it was left as it is", path.display()) };
    let start = hooks.entry("SessionStart").or_insert_with(|| json!([]));
    let Some(start) = start.as_array_mut() else { bail!("the 'SessionStart' hooks in {} are not a list; they were left as they are", path.display()) };
    start.retain(|e| !is_ours(e));
    // a new session, a resumed one, a cleared one, and after the conversation was compacted
    start.push(json!({ "matcher": "startup|resume|clear|compact", "hooks": [{ "type": "command", "command": command }] }));
    write(path, &v)
}

/// Take the hook out again. Returns false when it was not there.
pub fn uninstall_at(path: &Path) -> Result<bool> {
    let mut v = read(path)?;
    let Some(start) = v["hooks"]["SessionStart"].as_array_mut() else { return Ok(false) };
    let before = start.len();
    start.retain(|e| !is_ours(e));
    let removed = start.len() < before;
    if removed {
        if start.is_empty() {
            v["hooks"].as_object_mut().unwrap().remove("SessionStart");
        }
        write(path, &v)?;
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adds_and_removes_the_hook_without_touching_the_rest() {
        let dir = std::env::temp_dir().join(format!("td-test-{}-hook", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("settings.json");
        let original = "{\n  \"model\": \"sonnet\",\n  \"hooks\": {\n    \"SessionStart\": [\n      {\n        \"matcher\": \"\",\n        \"hooks\": [\n          {\n            \"type\": \"command\",\n            \"command\": \"echo hi\"\n          }\n        ]\n      }\n    ],\n    \"Stop\": []\n  },\n  \"theme\": \"dark\"\n}\n";
        std::fs::write(&path, original).unwrap();
        assert!(!installed_at(&path));

        install_at(&path, &format!("'/bin/td' context {MARK}")).unwrap();
        install_at(&path, &format!("'/new/td' context {MARK}")).unwrap();
        assert!(installed_at(&path));
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let start = v["hooks"]["SessionStart"].as_array().unwrap();
        // the hook that was there stays first; ours is there once, pointing at the newest binary
        assert_eq!(start.len(), 2);
        assert_eq!(start[0]["hooks"][0]["command"], "echo hi");
        assert_eq!(start[1]["hooks"][0]["command"], format!("'/new/td' context {MARK}"));
        // the order of the other settings is kept
        assert_eq!(v.as_object().unwrap().keys().collect::<Vec<_>>(), vec!["model", "hooks", "theme"]);
        // the settings as they were are kept next to the file
        assert_eq!(std::fs::read_to_string(path.with_extension("json.before-td")).unwrap(), original);

        assert!(uninstall_at(&path).unwrap());
        assert!(!uninstall_at(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), original);

        // a file that is not settings is refused and left alone; a missing one is created
        std::fs::write(&path, "[1, 2").unwrap();
        assert!(install_at(&path, "x").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "[1, 2");
        let fresh = dir.join("sub/settings.json");
        install_at(&fresh, &format!("td context {MARK}")).unwrap();
        assert!(installed_at(&fresh));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
