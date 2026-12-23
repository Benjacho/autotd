//! Self-updating binary support (`td update`) and non-blocking background auto-update.
//! Downloads prebuilt release archives from GitHub Releases, verifies SHA-256 against
//! `checksums.txt`, and atomically replaces the running executable on macOS, Linux, and Windows.

use crate::db::data_dir;
use crate::jira::Config;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

pub const REPO: &str = "Benjacho/autotd";
pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
const CHECK_TTL_SECS: i64 = 6 * 3600;

#[derive(Debug, Clone)]
pub struct ReleaseInfo {
    pub version: String,
    pub tag: String,
    pub asset_name: String,
    pub asset_url: String,
    pub checksums_url: Option<String>,
    pub html_url: String,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct UpdateState {
    last_checked_at: Option<String>,
    updated_to: Option<String>,
}

fn state_path() -> PathBuf {
    data_dir().join("update-check.json")
}

fn load_state() -> UpdateState {
    std::fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_state(st: &UpdateState) {
    let dir = data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(s) = serde_json::to_string_pretty(st) {
        let _ = std::fs::write(state_path(), s);
    }
}

pub fn current_target() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Some("aarch64-apple-darwin"),
        ("macos", "x86_64") => Some("x86_64-apple-darwin"),
        ("linux", "x86_64") => Some("x86_64-unknown-linux-gnu"),
        ("windows", "x86_64") => Some("x86_64-pc-windows-msvc"),
        _ => None,
    }
}

pub fn asset_name_for(target: &str) -> String {
    if target.contains("windows") {
        format!("td-{target}.zip")
    } else {
        format!("td-{target}.tar.gz")
    }
}

fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let clean = s.trim().trim_start_matches('v').split('-').next()?;
    let mut parts = clean.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    let patch = parts.next().unwrap_or("0").parse().ok()?;
    Some((major, minor, patch))
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_semver(latest), parse_semver(current)) {
        (Some(l), Some(c)) => l > c,
        _ => false,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn parse_checksum(checksums_text: &str, asset_name: &str) -> Option<String> {
    for line in checksums_text.lines() {
        let mut parts = line.split_whitespace();
        let Some(hash) = parts.next() else { continue };
        let Some(file) = parts.next() else { continue };
        let clean_file = file.trim_start_matches('*').trim_start_matches("./");
        if clean_file == asset_name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Some(hash.to_lowercase());
        }
    }
    None
}

fn http_agent(timeout_secs: u64) -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(timeout_secs)))
        .build()
        .into()
}

/// Query GitHub Releases for the latest release matching this OS/architecture.
pub fn fetch_latest(timeout_secs: u64) -> Result<ReleaseInfo> {
    let target = current_target().with_context(|| {
        format!(
            "prebuilt binaries are not available for {}/{} (use `cargo install --git https://github.com/{REPO}`)",
            std::env::consts::OS,
            std::env::consts::ARCH
        )
    })?;
    let asset_name = asset_name_for(target);
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let agent = http_agent(timeout_secs);
    let mut resp = agent
        .get(&url)
        .header("User-Agent", &format!("autotd/{CURRENT_VERSION}"))
        .header("Accept", "application/vnd.github+json")
        .call()
        .context("could not reach GitHub Releases API")?;
    let v: Value = resp.body_mut().read_json().context("invalid JSON from GitHub Releases API")?;
    let tag = v["tag_name"].as_str().context("release missing tag_name")?.to_string();
    let version = tag.trim_start_matches('v').to_string();
    let html_url = v["html_url"].as_str().unwrap_or("").to_string();
    let assets = v["assets"].as_array().map(Vec::as_slice).unwrap_or_default();
    let asset_url = assets
        .iter()
        .find(|a| a["name"].as_str() == Some(asset_name.as_str()))
        .and_then(|a| a["browser_download_url"].as_str())
        .map(String::from)
        .with_context(|| format!("release {tag} does not include asset '{asset_name}' yet"))?;
    let checksums_url = assets
        .iter()
        .find(|a| a["name"].as_str() == Some("checksums.txt"))
        .and_then(|a| a["browser_download_url"].as_str())
        .map(String::from);
    Ok(ReleaseInfo {
        version,
        tag,
        asset_name,
        asset_url,
        checksums_url,
        html_url,
    })
}

fn download_bytes(url: &str, timeout_secs: u64) -> Result<Vec<u8>> {
    let agent = http_agent(timeout_secs);
    let mut resp = agent
        .get(url)
        .header("User-Agent", &format!("autotd/{CURRENT_VERSION}"))
        .call()
        .with_context(|| format!("downloading {url}"))?;
    let mut buf = Vec::new();
    resp.body_mut().as_reader().read_to_end(&mut buf)?;
    Ok(buf)
}

fn extract_binary(archive_path: &Path, out_dir: &Path, is_zip: bool) -> Result<PathBuf> {
    if is_zip {
        #[cfg(windows)]
        {
            let script = format!(
                "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
                archive_path.display().to_string().replace('\'', "''"),
                out_dir.display().to_string().replace('\'', "''"),
            );
            let out = Command::new("powershell")
                .args(["-NoProfile", "-Command", &script])
                .output()
                .context("failed to run PowerShell Expand-Archive")?;
            if !out.status.success() {
                bail!("Expand-Archive failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
        }
        #[cfg(not(windows))]
        {
            let out = Command::new("unzip")
                .args(["-o", "-q"])
                .arg(archive_path)
                .arg("-d")
                .arg(out_dir)
                .output()
                .context("failed to run unzip")?;
            if !out.status.success() {
                bail!("unzip failed: {}", String::from_utf8_lossy(&out.stderr).trim());
            }
        }
    } else {
        let out = Command::new("tar")
            .args(["-xzf"])
            .arg(archive_path)
            .arg("-C")
            .arg(out_dir)
            .output()
            .context("failed to run tar")?;
        if !out.status.success() {
            bail!("tar extraction failed: {}", String::from_utf8_lossy(&out.stderr).trim());
        }
    }
    let bin_name = if cfg!(windows) { "td.exe" } else { "td" };
    let direct = out_dir.join(bin_name);
    if direct.exists() {
        return Ok(direct);
    }
    for entry in std::fs::read_dir(out_dir)?.flatten() {
        let candidate = entry.path().join(bin_name);
        if candidate.exists() {
            return Ok(candidate);
        }
    }
    bail!("extracted archive did not contain '{bin_name}'")
}

fn replace_current_exe(new_bin: &Path) -> Result<PathBuf> {
    let cur = std::env::current_exe().context("could not locate current td executable")?;
    let parent = cur.parent().context("executable has no parent directory")?;
    let staged = parent.join(if cfg!(windows) { ".td.update.exe" } else { ".td.update.tmp" });
    std::fs::copy(new_bin, &staged)
        .with_context(|| format!("could not write update into {} (check permissions)", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755))?;
        std::fs::rename(&staged, &cur).with_context(|| format!("replacing {}", cur.display()))?;
    }
    #[cfg(windows)]
    {
        let backup = parent.join("td.old.exe");
        let _ = std::fs::remove_file(&backup);
        std::fs::rename(&cur, &backup).with_context(|| format!("moving old binary aside at {}", cur.display()))?;
        if let Err(e) = std::fs::rename(&staged, &cur) {
            let _ = std::fs::rename(&backup, &cur);
            return Err(e).with_context(|| format!("moving new binary into {}", cur.display()));
        }
    }
    Ok(cur)
}

/// Remove any leftover `td.old.exe` left by a prior Windows self-update.
pub fn cleanup_old_exe() {
    #[cfg(windows)]
    if let Ok(cur) = std::env::current_exe()
        && let Some(parent) = cur.parent()
    {
        let _ = std::fs::remove_file(parent.join("td.old.exe"));
    }
}

/// Download, verify SHA-256, and install `rel` over the current `td` binary.
pub fn install_release(rel: &ReleaseInfo) -> Result<String> {
    let bytes = download_bytes(&rel.asset_url, 60)?;
    if let Some(cs_url) = &rel.checksums_url {
        let cs_bytes = download_bytes(cs_url, 15)?;
        let cs_text = String::from_utf8_lossy(&cs_bytes);
        let expected = parse_checksum(&cs_text, &rel.asset_name)
            .with_context(|| format!("checksums.txt did not contain an entry for {}", rel.asset_name))?;
        let actual = sha256_hex(&bytes);
        if actual != expected {
            bail!("SHA-256 mismatch for {} (expected {expected}, got {actual})", rel.asset_name);
        }
    }
    let tmp = std::env::temp_dir().join(format!("td-update-{}-{}", std::process::id(), Utc::now().timestamp_millis()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)?;
    let archive_path = tmp.join(&rel.asset_name);
    std::fs::write(&archive_path, &bytes)?;
    let extracted = extract_binary(&archive_path, &tmp, rel.asset_name.ends_with(".zip"));
    let installed = extracted.and_then(|bin| replace_current_exe(&bin));
    let _ = std::fs::remove_dir_all(&tmp);
    let dest = installed?;
    Ok(format!("Updated td v{CURRENT_VERSION} -> v{} ({})", rel.version, dest.display()))
}

/// Explicit CLI command: `td update [--check] [--force]`.
pub fn run_update(check_only: bool, force: bool) -> Result<String> {
    let rel = fetch_latest(15)?;
    let mut st = load_state();
    st.last_checked_at = Some(Utc::now().to_rfc3339());
    if !force && !is_newer(&rel.version, CURRENT_VERSION) {
        st.updated_to = None;
        save_state(&st);
        return Ok(format!("td v{CURRENT_VERSION} is already up to date (latest: {}).", rel.tag));
    }
    if check_only {
        save_state(&st);
        return Ok(format!(
            "Update available: v{CURRENT_VERSION} -> {} ({})\nRun `td update` to install it.",
            rel.tag, rel.html_url
        ));
    }
    let msg = install_release(&rel)?;
    st.updated_to = None;
    save_state(&st);
    if crate::focus::running() {
        let _ = crate::focus::install();
    }
    Ok(msg)
}

/// Silent background update run (invoked via detached `td update --background` on startup).
pub fn run_background_update() {
    let cfg = Config::load();
    if !cfg.auto_update_enabled() || std::env::var_os("TD_NO_AUTO_UPDATE").is_some() {
        return;
    }
    let mut st = load_state();
    st.last_checked_at = Some(Utc::now().to_rfc3339());
    save_state(&st);
    let Ok(rel) = fetch_latest(5) else { return };
    if !is_newer(&rel.version, CURRENT_VERSION) {
        return;
    }
    if install_release(&rel).is_ok() {
        st.updated_to = Some(rel.version);
        save_state(&st);
        if crate::focus::running() {
            let _ = crate::focus::install();
        }
    }
}

/// Non-blocking startup hook: if auto-update is enabled and >6h passed since the last check,
/// spawns a detached `td update --background` process (0ms latency for the user).
pub fn maybe_spawn_background_update() {
    cleanup_old_exe();
    if std::env::var_os("TD_NO_AUTO_UPDATE").is_some() || std::env::var_os("TD_INSIDE").is_some() {
        return;
    }
    if !Config::load().auto_update_enabled() {
        return;
    }
    let mut st = load_state();
    if let Some(last) = st.last_checked_at.as_deref()
        && let Ok(dt) = DateTime::parse_from_rfc3339(last)
        && (Utc::now() - dt.with_timezone(&Utc)).num_seconds() < CHECK_TTL_SECS
    {
        return;
    }
    // Stamp immediately so parallel terminals don't spawn duplicate update checks
    st.last_checked_at = Some(Utc::now().to_rfc3339());
    save_state(&st);
    let Ok(exe) = std::env::current_exe() else { return };
    let mut cmd = Command::new(exe);
    cmd.args(["update", "--background"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_NO_WINDOW);
    }
    let _ = cmd.spawn();
}

/// Return a one-time notice if a background auto-update installed a newer binary while `td` was running.
pub fn take_updated_notice() -> Option<String> {
    let mut st = load_state();
    let updated = st.updated_to.take()?;
    save_state(&st);
    if is_newer(&updated, CURRENT_VERSION) {
        Some(format!("Updated td to v{updated} in background — restart td to use it"))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn semver_comparison_handles_v_prefix_and_ordering() {
        assert!(is_newer("v0.2.0", "0.1.0"));
        assert!(is_newer("0.1.1", "0.1.0"));
        assert!(is_newer("1.0.0", "0.9.9"));
        assert!(!is_newer("v0.1.0", "0.1.0"));
        assert!(!is_newer("0.1.0", "0.2.0"));
        assert!(!is_newer("not-a-version", "0.1.0"));
    }

    #[test]
    fn parses_checksums_file_and_verifies_sha256() {
        let data = b"hello autotd";
        let hash = sha256_hex(data);
        assert_eq!(hash.len(), 64);
        let file = format!(
            "0000000000000000000000000000000000000000000000000000000000000000  other.tar.gz\n{hash}  ./td-aarch64-apple-darwin.tar.gz\n"
        );
        assert_eq!(
            parse_checksum(&file, "td-aarch64-apple-darwin.tar.gz").as_deref(),
            Some(hash.as_str())
        );
        assert_eq!(parse_checksum(&file, "missing.zip"), None);
    }

    #[test]
    fn asset_name_matches_platform_conventions() {
        assert_eq!(asset_name_for("aarch64-apple-darwin"), "td-aarch64-apple-darwin.tar.gz");
        assert_eq!(asset_name_for("x86_64-unknown-linux-gnu"), "td-x86_64-unknown-linux-gnu.tar.gz");
        assert_eq!(asset_name_for("x86_64-pc-windows-msvc"), "td-x86_64-pc-windows-msvc.zip");
    }
}
