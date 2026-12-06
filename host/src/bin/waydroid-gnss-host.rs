//! On-demand GeoClue bridge for Waydroid.
//!
//! Listens on a unix socket (bind-mounted into the container). The privileged
//! guest app sends `DEMAND` while Android has a non-empty gps/network provider
//! request. This process calls GeoClue `Start` only then, at accuracy level 8
//! (EXACT), and `Stop` after a linger when demand drops, the guest disconnects,
//! or the Waydroid container is frozen.
//!
//! `waydroid-geoclue-fix` remains the always-on CLI. Do not run both.
//!
//! Protocol: `protocol/gnss-v1.md`.

use std::collections::HashSet;
use std::ffi::CString;
use std::fs;
use std::io::{self, BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use waydroid_bt_host::gnss::cgroup::{
    candidate_cgroup_events, cgroup_events_from_proc, freezer_state_from_proc, init_pid_candidates,
    parse_freeze_file, parse_pid_file,
};
use waydroid_bt_host::gnss::demand::{Controller, FsmEvent};
use waydroid_bt_host::gnss::geoclue::LazyDbus;
use waydroid_bt_host::gnss::protocol::{
    fix_is_fresh, format_compat_line, format_demand, format_fix_line, hello_line, parse_line, Fix,
    Incoming, PROTOCOL_MAJOR,
};

struct Args {
    socket: PathBuf,
    desktop_id: String,
    accuracy_level: u32,
    linger: Duration,
    out: Option<PathBuf>,
    fix_max_age: Duration,
    cgroup_events: Option<PathBuf>,
    lxc_dir: PathBuf,
    socket_mode: u32,
}

fn parse_args() -> Args {
    let mut a = Args {
        socket: PathBuf::from("/run/waydroid-gnss/host.sock"),
        desktop_id: "waydroid-gps-forward".into(),
        accuracy_level: 8,
        linger: Duration::from_secs(10),
        out: Some(PathBuf::from("/run/waydroid-host-stack/gps-fix")),
        fix_max_age: Duration::from_secs(30),
        cgroup_events: None,
        lxc_dir: PathBuf::from("/var/lib/waydroid/lxc/waydroid"),
        socket_mode: 0o666,
    };
    let mut it = std::env::args().skip(1);
    while let Some(x) = it.next() {
        let need = |it: &mut dyn Iterator<Item = String>, flag: &str| -> String {
            it.next().unwrap_or_else(|| {
                eprintln!("missing value for {flag}");
                std::process::exit(2);
            })
        };
        match x.as_str() {
            "--socket" => a.socket = PathBuf::from(need(&mut it, "--socket")),
            "--desktop-id" => a.desktop_id = need(&mut it, "--desktop-id"),
            "--accuracy-level" => {
                a.accuracy_level = need(&mut it, "--accuracy-level").parse().unwrap_or(8);
            }
            "--linger-s" => {
                let s: u64 = need(&mut it, "--linger-s").parse().unwrap_or(10);
                a.linger = Duration::from_secs(s);
            }
            "--out" => a.out = Some(PathBuf::from(need(&mut it, "--out"))),
            "--no-out" => a.out = None,
            "--fix-max-age-s" => {
                let s: u64 = need(&mut it, "--fix-max-age-s").parse().unwrap_or(30);
                a.fix_max_age = Duration::from_secs(s);
            }
            "--cgroup-events" => {
                a.cgroup_events = Some(PathBuf::from(need(&mut it, "--cgroup-events")))
            }
            "--lxc-dir" => a.lxc_dir = PathBuf::from(need(&mut it, "--lxc-dir")),
            "--socket-mode" => a.socket_mode = parse_mode(&need(&mut it, "--socket-mode")),
            "-h" | "--help" => {
                eprintln!(
                    "usage: waydroid-gnss-host [--socket PATH] [--desktop-id ID] [--accuracy-level N]\n\
                     [--linger-s N] [--out PATH | --no-out] [--fix-max-age-s N]\n\
                     [--cgroup-events PATH] [--lxc-dir PATH] [--socket-mode OCTAL]"
                );
                std::process::exit(0);
            }
            other => {
                eprintln!("unknown arg {other}");
                std::process::exit(2);
            }
        }
    }
    a
}

/// chmod-style octal (`666` → 0o666).
fn parse_mode(s: &str) -> u32 {
    let hex = s.strip_prefix("0o").unwrap_or(s);
    u32::from_str_radix(hex, 8).unwrap_or(0o666)
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn write_atomic(path: &Path, line: &str) {
    if let Some(dir) = path.parent() {
        if let Err(e) = fs::create_dir_all(dir) {
            eprintln!("GNSS compat mkdir {}: {e}", dir.display());
            return;
        }
    }
    let tmp = {
        let mut t = path.as_os_str().to_os_string();
        t.push(".tmp");
        PathBuf::from(t)
    };
    if let Err(e) = fs::write(&tmp, format!("{line}\n")) {
        eprintln!("GNSS compat write {}: {e}", tmp.display());
        return;
    }
    if let Err(e) = fs::rename(&tmp, path) {
        eprintln!("GNSS compat rename {}: {e}", path.display());
    }
}

struct GuestSlot {
    writer: Option<UnixStream>,
    generation: u64,
}

enum DaemonEvent {
    GuestConnected { generation: u64 },
    GuestLine { generation: u64, line: String },
    GuestDisconnected { generation: u64 },
    Frozen(bool),
    Fix(Fix),
}

enum WorkerIn {
    Event(FsmEvent),
}

fn bind_socket(path: &Path, mode: u32) -> io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o755));
    }
    let _ = fs::remove_file(path);
    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

/// Write one line without blocking. A frozen guest cannot read; blocking here
/// would also block `Stop()`, which is the case that must stay responsive.
/// `EAGAIN` drops the line and keeps the connection. Other errors drop it.
fn send_guest(slot: &Mutex<GuestSlot>, line: &str) -> bool {
    let g = slot.lock().unwrap_or_else(|e| e.into_inner());
    let Some(w) = g.writer.as_ref() else {
        return false;
    };
    let fd = w.as_raw_fd();
    let bytes = line.as_bytes();
    let mut off = 0;
    while off < bytes.len() {
        let n = unsafe {
            libc::send(
                fd,
                bytes[off..].as_ptr() as *const libc::c_void,
                bytes.len() - off,
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            let again = err.raw_os_error() == Some(libc::EAGAIN)
                || err.raw_os_error() == Some(libc::EWOULDBLOCK);
            if again {
                eprintln!("GNSS guest write would block; dropping line");
                return true;
            }
            eprintln!("GNSS guest write: {err}");
            return false;
        }
        if n == 0 {
            return false;
        }
        off += n as usize;
    }
    true
}

fn accept_loop(
    listener: UnixListener,
    slot: std::sync::Arc<Mutex<GuestSlot>>,
    tx: Sender<DaemonEvent>,
) {
    loop {
        let stream = match listener.accept() {
            Ok((s, _)) => s,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => {
                eprintln!("GNSS accept: {e}");
                thread::sleep(Duration::from_millis(200));
                continue;
            }
        };
        let generation = {
            let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(old) = g.writer.take() {
                let _ = old.shutdown(std::net::Shutdown::Both);
            }
            g.generation = g.generation.saturating_add(1);
            match stream.try_clone() {
                Ok(writer) => g.writer = Some(writer),
                Err(e) => {
                    eprintln!("GNSS clone guest socket: {e}");
                    continue;
                }
            }
            g.generation
        };
        if tx.send(DaemonEvent::GuestConnected { generation }).is_err() {
            return;
        }
        let tx2 = tx.clone();
        thread::spawn(move || guest_reader(stream, generation, tx2));
    }
}

fn guest_reader(stream: UnixStream, generation: u64, tx: Sender<DaemonEvent>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {
                if line.len() > 2048 {
                    eprintln!("GNSS guest line too long");
                    break;
                }
                let text = line.trim().to_string();
                if text.is_empty() {
                    continue;
                }
                if tx
                    .send(DaemonEvent::GuestLine {
                        generation,
                        line: text,
                    })
                    .is_err()
                {
                    return;
                }
            }
            Err(e) => {
                eprintln!("GNSS guest read: {e}");
                break;
            }
        }
    }
    let _ = tx.send(DaemonEvent::GuestDisconnected { generation });
}

fn tell(tx: &Sender<WorkerIn>, ev: FsmEvent) {
    if tx.send(WorkerIn::Event(ev)).is_err() {
        eprintln!("GNSS worker gone");
        std::process::exit(1);
    }
}

fn apply_worker(
    controller: &mut Controller<LazyDbus>,
    ev: FsmEvent,
    now_ms: u64,
    retry_at: &mut Option<u64>,
) {
    let before = controller.fsm.linger_deadline_ms();
    let result = controller.handle(ev, now_ms);
    if before.is_none() {
        if let Some(until) = controller.fsm.linger_deadline_ms() {
            eprintln!("GEOCLUE_LINGER ms={}", until.saturating_sub(now_ms));
        }
    }
    if let Err(e) = result {
        eprintln!("GNSS geo: {e}");
        *retry_at = Some(now_ms.saturating_add(5_000));
        // A failed Stop re-arms an already-due linger. Sleep once so a
        // refusing bus cannot spin the worker.
        thread::sleep(Duration::from_millis(500));
    }
}

fn drain_fixes(fix_rx: &Receiver<Fix>, main_tx: &Sender<DaemonEvent>) {
    while let Ok(fix) = fix_rx.try_recv() {
        if main_tx.send(DaemonEvent::Fix(fix)).is_err() {
            return;
        }
    }
}

fn worker_loop(
    rx: Receiver<WorkerIn>,
    fix_rx: Receiver<Fix>,
    main_tx: Sender<DaemonEvent>,
    mut controller: Controller<LazyDbus>,
) {
    let t0 = Instant::now();
    let mono = || t0.elapsed().as_millis() as u64;
    let mut retry_at: Option<u64> = None;
    loop {
        drain_fixes(&fix_rx, &main_tx);
        if controller.geo.is_running() {
            loop {
                match rx.try_recv() {
                    Ok(WorkerIn::Event(ev)) => {
                        apply_worker(&mut controller, ev, mono(), &mut retry_at)
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if let Err(e) = controller.geo.pump(Duration::from_millis(200)) {
                eprintln!("GNSS dbus disconnected: {e}");
                std::process::exit(1);
            }
            drain_fixes(&fix_rx, &main_tx);
            let now = mono();
            if controller
                .fsm
                .linger_deadline_ms()
                .is_some_and(|t| now >= t)
            {
                apply_worker(&mut controller, FsmEvent::LingerElapsed, now, &mut retry_at);
            }
            if retry_at.is_some_and(|t| now >= t) {
                retry_at = None;
                apply_worker(&mut controller, FsmEvent::Reconcile, mono(), &mut retry_at);
            }
        } else {
            let now = mono();
            let mut wait = Duration::from_secs(3600);
            if let Some(until) = controller.fsm.linger_deadline_ms() {
                wait = Duration::from_millis(until.saturating_sub(now));
            }
            if let Some(until) = retry_at {
                let w = Duration::from_millis(until.saturating_sub(now));
                if w < wait {
                    wait = w;
                }
            }
            match rx.recv_timeout(wait) {
                Ok(WorkerIn::Event(ev)) => apply_worker(&mut controller, ev, mono(), &mut retry_at),
                Err(RecvTimeoutError::Timeout) => {
                    let now = mono();
                    if controller
                        .fsm
                        .linger_deadline_ms()
                        .is_some_and(|t| now >= t)
                    {
                        apply_worker(&mut controller, FsmEvent::LingerElapsed, now, &mut retry_at);
                    }
                    if retry_at.is_some_and(|t| now >= t) {
                        retry_at = None;
                        apply_worker(&mut controller, FsmEvent::Reconcile, mono(), &mut retry_at);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn file_is_freeze_source(path: &Path) -> bool {
    fs::read_to_string(path)
        .ok()
        .and_then(|t| parse_freeze_file(&t))
        .is_some()
}

fn freeze_file_from_pid(pid: u32) -> Option<PathBuf> {
    let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
    if let Some(p) = cgroup_events_from_proc(&text) {
        let path = PathBuf::from(&p);
        if path.is_file() {
            return Some(path);
        }
    }
    if let Some(p) = freezer_state_from_proc(&text) {
        let path = PathBuf::from(&p);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn score_freeze_path(path: &Path) -> u32 {
    let s = path.to_string_lossy();
    let mut score = 1;
    if s.contains("payload") {
        score += 10;
    }
    if s.contains("lxc") {
        score += 3;
    }
    if s.ends_with("cgroup.events") {
        score += 2;
    }
    score
}

/// Only the LXC payload cgroup is frozen by Waydroid. Service cgroups such as
/// the user's waydroid-session.service or lxc.monitor.waydroid also match the
/// name walk but never freeze, so they must never be watched.
fn is_payload_freeze_path(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.contains("lxc.payload") || s.contains("/lxc/waydroid/")
}

fn consider(best: &mut Option<(u32, PathBuf)>, path: PathBuf) {
    if !is_payload_freeze_path(&path) || !file_is_freeze_source(&path) {
        return;
    }
    let score = score_freeze_path(&path);
    if best.as_ref().map(|(s, _)| score > *s).unwrap_or(true) {
        *best = Some((score, path));
    }
}

fn walk_waydroid(dir: &Path, depth: u32, budget: &mut u32, best: &mut Option<(u32, PathBuf)>) {
    if depth == 0 || *budget == 0 {
        return;
    }
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(_) => return,
    };
    for ent in rd.flatten() {
        if *budget == 0 {
            return;
        }
        *budget -= 1;
        let path = ent.path();
        if !path.is_dir() {
            continue;
        }
        let name = ent.file_name().to_string_lossy().to_string();
        if name.contains("waydroid") {
            consider(best, path.join("cgroup.events"));
            consider(best, path.join("freezer.state"));
        }
        walk_waydroid(&path, depth - 1, budget, best);
    }
}

fn pinned_freeze_file(explicit: &Option<PathBuf>) -> Option<PathBuf> {
    if let Some(p) = explicit {
        return Some(p.clone());
    }
    std::env::var("WAYDROID_CGROUP_EVENTS")
        .ok()
        .map(PathBuf::from)
}

fn discover_freeze_file(explicit: &Option<PathBuf>, lxc_dir: &Path) -> Option<PathBuf> {
    // An explicit path is not guessed past. A wrong automatic match (the
    // service cgroup instead of the LXC payload) would stop GNSS at the wrong time.
    if let Some(p) = pinned_freeze_file(explicit) {
        return p.is_file().then_some(p);
    }
    let mut best = None;
    for c in candidate_cgroup_events() {
        consider(&mut best, PathBuf::from(c));
    }
    for pid_path in init_pid_candidates(lxc_dir) {
        if let Some(pid) = fs::read_to_string(&pid_path)
            .ok()
            .and_then(|t| parse_pid_file(&t))
        {
            if let Some(found) = freeze_file_from_pid(pid) {
                consider(&mut best, found);
            }
        }
    }
    let mut budget = 4000u32;
    walk_waydroid(Path::new("/sys/fs/cgroup"), 6, &mut budget, &mut best);
    best.map(|(_, p)| p)
}

struct InFd(i32);
impl Drop for InFd {
    fn drop(&mut self) {
        unsafe { libc::close(self.0) };
    }
}

fn add_watch(fd: i32, path: &Path, seen: &mut HashSet<PathBuf>) -> bool {
    if !path.is_dir() || !seen.insert(path.to_path_buf()) {
        return false;
    }
    let Ok(c) = CString::new(path.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    let mask = libc::IN_CREATE
        | libc::IN_MOVED_TO
        | libc::IN_CLOSE_WRITE
        | libc::IN_DELETE
        | libc::IN_ONLYDIR;
    let wd = unsafe { libc::inotify_add_watch(fd, c.as_ptr(), mask) };
    wd >= 0
}

fn watch_freeze_file(path: &Path, tx: &Sender<DaemonEvent>) -> io::Result<()> {
    let text = fs::read_to_string(path)?;
    if let Some(frozen) = parse_freeze_file(&text) {
        eprintln!(
            "CGROUP_WATCH path={} frozen={}",
            path.display(),
            u8::from(frozen)
        );
        let _ = tx.send(DaemonEvent::Frozen(frozen));
    } else {
        eprintln!("CGROUP_WATCH path={} (no frozen key yet)", path.display());
    }
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = InFd(fd);
    let c_path = CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
    let wd = unsafe {
        libc::inotify_add_watch(
            fd,
            c_path.as_ptr(),
            libc::IN_MODIFY | libc::IN_ATTRIB | libc::IN_DELETE_SELF | libc::IN_MOVE_SELF,
        )
    };
    if wd < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut last = parse_freeze_file(&text);
    let mut buf = [0u8; 4096];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Ok(());
        }
        let mut modified = false;
        let mut gone = false;
        let mut off = 0usize;
        while off + std::mem::size_of::<libc::inotify_event>() <= n as usize {
            let ev = unsafe { &*(buf.as_ptr().add(off) as *const libc::inotify_event) };
            if ev.mask & (libc::IN_DELETE_SELF | libc::IN_MOVE_SELF | libc::IN_IGNORED) != 0 {
                gone = true;
            }
            if ev.mask & (libc::IN_MODIFY | libc::IN_ATTRIB) != 0 {
                modified = true;
            }
            let step = std::mem::size_of::<libc::inotify_event>() + ev.len as usize;
            if step == 0 {
                break;
            }
            off = off.saturating_add(step);
        }
        if modified {
            match fs::read_to_string(path) {
                Ok(text) => {
                    if let Some(frozen) = parse_freeze_file(&text) {
                        if last != Some(frozen) {
                            last = Some(frozen);
                            let _ = tx.send(DaemonEvent::Frozen(frozen));
                        }
                    }
                }
                Err(_) => gone = true,
            }
        }
        if gone {
            eprintln!("GNSS cgroup file went away: {}", path.display());
            return Ok(());
        }
    }
}

fn event_name(ev: &libc::inotify_event) -> Option<String> {
    if ev.len == 0 {
        return None;
    }
    let ptr = unsafe { (ev as *const libc::inotify_event).add(1) as *const u8 };
    let bytes = unsafe { std::slice::from_raw_parts(ptr, ev.len as usize) };
    let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
    let name = String::from_utf8_lossy(&bytes[..end]);
    if name.is_empty() {
        None
    } else {
        Some(name.into_owned())
    }
}

/// Block in inotify until a directory we care about changes, then return so
/// the caller can rediscover. Returns Err only when no directory can be watched.
fn wait_for_cgroup_change(explicit: &Option<PathBuf>, lxc_dir: &Path) -> io::Result<()> {
    let fd = unsafe { libc::inotify_init1(libc::IN_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = InFd(fd);
    let mut seen = HashSet::new();
    let mut roots = vec![
        lxc_dir.to_path_buf(),
        PathBuf::from("/sys/fs/cgroup/system.slice"),
        PathBuf::from("/sys/fs/cgroup"),
        PathBuf::from("/var/lib/waydroid/lxc"),
    ];
    if let Some(p) = explicit.as_ref().and_then(|p| p.parent()) {
        roots.push(p.to_path_buf());
    }
    let mut any = false;
    for r in &roots {
        any |= add_watch(fd, r, &mut seen);
    }
    if !any {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "no cgroup directory to watch",
        ));
    }
    let mut buf = [0u8; 8192];
    loop {
        let n = unsafe { libc::read(fd, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
        if n < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err);
        }
        if n == 0 {
            return Ok(());
        }
        // One or more creates happened. Rediscover; the caller loops if the
        // freeze file is still missing and we block here again.
        let mut off = 0usize;
        let mut interesting = false;
        while off + std::mem::size_of::<libc::inotify_event>() <= n as usize {
            let ev = unsafe { &*(buf.as_ptr().add(off) as *const libc::inotify_event) };
            if let Some(name) = event_name(ev) {
                if name.contains("waydroid")
                    || name.contains("lxc")
                    || name == "cgroup.events"
                    || name == "init.pid"
                {
                    interesting = true;
                }
            } else {
                interesting = true;
            }
            let step = std::mem::size_of::<libc::inotify_event>() + ev.len as usize;
            if step == 0 {
                break;
            }
            off = off.saturating_add(step);
        }
        if interesting || discover_freeze_file(explicit, lxc_dir).is_some() {
            return Ok(());
        }
    }
}

fn cgroup_loop(explicit: Option<PathBuf>, lxc_dir: PathBuf, tx: Sender<DaemonEvent>) {
    let mut logged = false;
    loop {
        if let Some(path) = discover_freeze_file(&explicit, &lxc_dir) {
            logged = false;
            if let Err(e) = watch_freeze_file(&path, &tx) {
                eprintln!("GNSS cgroup watch {}: {e}", path.display());
            }
            continue;
        }
        if !logged {
            logged = true;
            eprintln!(
                "CGROUP_WATCH_UNAVAILABLE no cgroup.events frozen key found under the Waydroid container. GNSS will not stop on screen-off freeze until the file appears. Set WAYDROID_CGROUP_EVENTS or pass --cgroup-events PATH (cgroup v2 cgroup.events, or a v1 freezer.state). Searched well-known paths, pid files in {}, and /sys/fs/cgroup.",
                lxc_dir.display()
            );
        }
        if let Err(e) = wait_for_cgroup_change(&explicit, &lxc_dir) {
            eprintln!("CGROUP_WATCH_UNAVAILABLE inotify: {e}. Pass --cgroup-events. Not polling.");
            loop {
                thread::park_timeout(Duration::from_secs(3600));
            }
        }
    }
}

fn generation_is_current(slot: &Mutex<GuestSlot>, generation: u64) -> bool {
    slot.lock().unwrap_or_else(|e| e.into_inner()).generation == generation
}

fn drop_guest(slot: &Mutex<GuestSlot>, generation: u64) {
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    if g.generation == generation {
        if let Some(w) = g.writer.take() {
            let _ = w.shutdown(std::net::Shutdown::Both);
        }
    }
}

fn main() {
    let args = parse_args();
    let listener = match bind_socket(&args.socket, args.socket_mode) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("GNSS listen {}: {e}", args.socket.display());
            std::process::exit(1);
        }
    };
    // Touch the socket so a restrictive umask cannot leave it owner-only.
    let _ = fs::set_permissions(&args.socket, fs::Permissions::from_mode(args.socket_mode));
    eprintln!(
        "GNSS_HOST socket={} mode={:04o} linger_s={} accuracy={} desktop_id={} out={}",
        args.socket.display(),
        args.socket_mode,
        args.linger.as_secs(),
        args.accuracy_level,
        args.desktop_id,
        args.out
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".into())
    );

    let (ev_tx, ev_rx) = mpsc::channel::<DaemonEvent>();
    let (fix_tx, fix_rx) = mpsc::channel::<Fix>();
    let (worker_tx, worker_rx) = mpsc::channel::<WorkerIn>();

    let controller = Controller::new(
        LazyDbus::new(fix_tx),
        args.linger,
        args.accuracy_level,
        args.desktop_id.clone(),
    );
    let fixes_to_main = ev_tx.clone();
    thread::spawn(move || worker_loop(worker_rx, fix_rx, fixes_to_main, controller));

    let slot = std::sync::Arc::new(Mutex::new(GuestSlot {
        writer: None,
        generation: 0,
    }));
    {
        let slot = slot.clone();
        let tx = ev_tx.clone();
        thread::spawn(move || accept_loop(listener, slot, tx));
    }
    {
        let tx = ev_tx.clone();
        let explicit = args.cgroup_events.clone();
        let lxc = args.lxc_dir.clone();
        thread::spawn(move || cgroup_loop(explicit, lxc, tx));
    }

    let max_age_ms = args.fix_max_age.as_millis() as u64;
    let mut last_fix: Option<Fix> = None;

    while let Ok(ev) = ev_rx.recv() {
        match ev {
            DaemonEvent::GuestConnected { generation } => {
                if !generation_is_current(&slot, generation) {
                    continue;
                }
                eprintln!("GUEST_CONNECT");
                let hello = format!("{}\n", hello_line());
                if !send_guest(&slot, &hello) {
                    drop_guest(&slot, generation);
                    tell(&worker_tx, FsmEvent::Disconnected);
                    continue;
                }
                if let Some(fix) = &last_fix {
                    if fix_is_fresh(fix.unix_ms, unix_now_ms(), max_age_ms) {
                        let line = format!("{}\n", format_fix_line(fix));
                        let _ = send_guest(&slot, &line);
                    }
                }
                tell(&worker_tx, FsmEvent::Connected);
            }
            DaemonEvent::GuestLine { generation, line } => {
                if !generation_is_current(&slot, generation) {
                    continue;
                }
                match parse_line(&line) {
                    Ok(Incoming::Hello { major }) => {
                        eprintln!("GUEST_HELLO major={major}");
                        if major != PROTOCOL_MAJOR {
                            eprintln!("GNSS protocol major {major} is not {PROTOCOL_MAJOR}; closing guest");
                            drop_guest(&slot, generation);
                            tell(&worker_tx, FsmEvent::Disconnected);
                        }
                    }
                    Ok(Incoming::Demand(d)) => {
                        eprintln!("{}", format_demand(&d));
                        tell(&worker_tx, FsmEvent::Demand(d));
                    }
                    Ok(Incoming::Fix(_)) | Ok(Incoming::Ignore) => {}
                    Err(e) => eprintln!("GNSS bad guest line: {e}: {line}"),
                }
            }
            DaemonEvent::GuestDisconnected { generation } => {
                if !generation_is_current(&slot, generation) {
                    continue;
                }
                eprintln!("GUEST_DISCONNECT");
                drop_guest(&slot, generation);
                tell(&worker_tx, FsmEvent::Disconnected);
            }
            DaemonEvent::Frozen(frozen) => {
                eprintln!("FROZEN {}", u8::from(frozen));
                tell(&worker_tx, FsmEvent::SetFrozen(frozen));
            }
            DaemonEvent::Fix(fix) => {
                let wire = format_fix_line(&fix);
                eprintln!("{wire}");
                if let Some(path) = &args.out {
                    write_atomic(path, &format_compat_line(&fix));
                }
                let line = format!("{wire}\n");
                let _ = send_guest(&slot, &line);
                last_fix = Some(fix);
            }
        }
    }
}

#[cfg(test)]
mod freeze_path_tests {
    use std::path::Path;
    #[test]
    fn only_lxc_payload_paths_are_freeze_sources() {
        assert!(super::is_payload_freeze_path(Path::new("/sys/fs/cgroup/lxc.payload.waydroid/cgroup.events")));
        assert!(super::is_payload_freeze_path(Path::new("/sys/fs/cgroup/system.slice/waydroid-container.service/lxc/waydroid/cgroup.events")));
        assert!(!super::is_payload_freeze_path(Path::new("/sys/fs/cgroup/user.slice/user-60434.slice/user@60434.service/app.slice/waydroid-session.service/cgroup.events")));
        assert!(!super::is_payload_freeze_path(Path::new("/sys/fs/cgroup/lxc.monitor.waydroid/cgroup.events")));
        assert!(!super::is_payload_freeze_path(Path::new("/sys/fs/cgroup/system.slice/waydroid-container.service/cgroup.events")));
    }
}
