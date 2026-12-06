//! Container freeze detection.
//!
//! Waydroid freezes the LXC payload with the cgroup freezer when the session
//! is idle. On cgroup v2 that shows up as `frozen 0|1` in `cgroup.events`.
//! The daemon watches that file with inotify (see `waydroid-gnss-host`); this
//! module is the pure parsing and path mapping those watches use.
//!
//! Fallback when discovery fails: GNSS follows guest demand and disconnect
//! only. Set `WAYDROID_CGROUP_EVENTS` or `--cgroup-events` to the file. A
//! cgroup v1 `freezer.state` (`FROZEN` / `THAWED`) is accepted if that path
//! is what discovery finds.

use std::path::{Path, PathBuf};

/// Well-known `cgroup.events` paths, most specific first.
pub fn candidate_cgroup_events() -> &'static [&'static str] {
    &[
        "/sys/fs/cgroup/system.slice/waydroid-container.service/lxc.payload.waydroid/cgroup.events",
        "/sys/fs/cgroup/system.slice/waydroid-container.service/payloads/lxc.payload.waydroid/cgroup.events",
        "/sys/fs/cgroup/system.slice/waydroid-container.service/lxc/waydroid/cgroup.events",
        "/sys/fs/cgroup/lxc.payload.waydroid/cgroup.events",
        "/sys/fs/cgroup/lxc/waydroid/cgroup.events",
    ]
}

pub fn init_pid_candidates(lxc_dir: &Path) -> Vec<PathBuf> {
    vec![
        lxc_dir.join("init.pid"),
        lxc_dir.join("pid"),
        PathBuf::from("/run/lxc/waydroid/pid"),
        PathBuf::from("/run/lxc/waydroid/init.pid"),
    ]
}

/// `Some(true)` when frozen, `Some(false)` when not, `None` if the key is absent.
pub fn parse_cgroup_events(text: &str) -> Option<bool> {
    for line in text.lines() {
        let mut it = line.split_whitespace();
        if it.next() == Some("frozen") {
            return match it.next() {
                Some("1") => Some(true),
                Some("0") => Some(false),
                _ => None,
            };
        }
    }
    None
}

/// cgroup v1 freezer state file. `FREEZING` counts as frozen so GNSS stops
/// during the transition instead of waiting for the next sample.
pub fn parse_freezer_state(text: &str) -> Option<bool> {
    match text.trim() {
        "FROZEN" | "FREEZING" => Some(true),
        "THAWED" => Some(false),
        _ => None,
    }
}

/// Prefer a `frozen` key. Otherwise accept a v1 `freezer.state` word.
pub fn parse_freeze_file(text: &str) -> Option<bool> {
    if text
        .lines()
        .any(|l| l.split_whitespace().next() == Some("frozen"))
    {
        return parse_cgroup_events(text);
    }
    parse_freezer_state(text)
}

/// Map `/proc/<pid>/cgroup` to a cgroup v2 `cgroup.events` path.
///
/// The unified hierarchy line looks like `0::/system.slice/...`.
pub fn cgroup_events_from_proc(proc_cgroup: &str) -> Option<String> {
    for line in proc_cgroup.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let mut parts = line.splitn(3, ':');
        let id = parts.next().unwrap_or("");
        let _ctrls = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        // v2 unified entry is hierarchy 0 with an empty controller list.
        if id.split(',').any(|h| h == "0") && path.starts_with('/') {
            let rel = path.trim_start_matches('/');
            if rel.is_empty() {
                return Some("/sys/fs/cgroup/cgroup.events".to_string());
            }
            return Some(format!("/sys/fs/cgroup/{rel}/cgroup.events"));
        }
    }
    None
}

/// Map a v1 `freezer` controller line to `freezer.state`.
pub fn freezer_state_from_proc(proc_cgroup: &str) -> Option<String> {
    for line in proc_cgroup.lines() {
        let line = line.trim();
        let mut parts = line.splitn(3, ':');
        let _id = parts.next()?;
        let ctrls = parts.next()?;
        let path = parts.next()?;
        if ctrls.split(',').any(|c| c == "freezer") && path.starts_with('/') {
            let rel = path.trim_start_matches('/');
            return Some(format!("/sys/fs/cgroup/freezer/{rel}/freezer.state"));
        }
    }
    None
}

/// Read a pid file (`123\n`). `0` and non-numeric contents are rejected.
pub fn parse_pid_file(text: &str) -> Option<u32> {
    let pid: u32 = text.trim().parse().ok()?;
    if pid == 0 {
        None
    } else {
        Some(pid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frozen_key() {
        assert_eq!(parse_cgroup_events("populated 1\nfrozen 0\n"), Some(false));
        assert_eq!(parse_cgroup_events("populated 0\nfrozen 1\n"), Some(true));
        assert_eq!(parse_cgroup_events("frozen 1 extra ignored\n"), Some(true));
        assert_eq!(parse_cgroup_events("populated 1\n"), None);
        assert_eq!(parse_cgroup_events("frozen maybe\n"), None);
        assert_eq!(parse_cgroup_events(""), None);
    }

    #[test]
    fn parses_freezer_state_and_combined() {
        assert_eq!(parse_freezer_state("FROZEN\n"), Some(true));
        assert_eq!(parse_freezer_state("THAWED"), Some(false));
        assert_eq!(parse_freezer_state("FREEZING"), Some(true));
        assert_eq!(parse_freezer_state("nope"), None);
        assert_eq!(parse_freeze_file("populated 1\nfrozen 0\n"), Some(false));
        assert_eq!(parse_freeze_file("FROZEN\n"), Some(true));
        assert_eq!(parse_freeze_file("populated 1\n"), None);
    }

    #[test]
    fn maps_proc_cgroup_v2() {
        let hybrid = "\
11:cpuset:/\n\
10:memory:/system.slice/waydroid-container.service\n\
0::/system.slice/waydroid-container.service/lxc.payload.waydroid\n";
        assert_eq!(
            cgroup_events_from_proc(hybrid).as_deref(),
            Some(
                "/sys/fs/cgroup/system.slice/waydroid-container.service/lxc.payload.waydroid/cgroup.events"
            )
        );
        assert_eq!(
            cgroup_events_from_proc("0::/\n").as_deref(),
            Some("/sys/fs/cgroup/cgroup.events")
        );
        assert_eq!(cgroup_events_from_proc("2:cpu:/foo\n"), None);
    }

    #[test]
    fn maps_v1_freezer_controller() {
        let text = "3:freezer:/lxc/waydroid\n2:memory:/\n";
        assert_eq!(
            freezer_state_from_proc(text).as_deref(),
            Some("/sys/fs/cgroup/freezer/lxc/waydroid/freezer.state")
        );
    }

    #[test]
    fn pid_file() {
        assert_eq!(parse_pid_file("4242\n"), Some(4242));
        assert_eq!(parse_pid_file("  7 "), Some(7));
        assert_eq!(parse_pid_file("0\n"), None);
        assert_eq!(parse_pid_file("-1\n"), None);
        assert_eq!(parse_pid_file("nope"), None);
    }
}
