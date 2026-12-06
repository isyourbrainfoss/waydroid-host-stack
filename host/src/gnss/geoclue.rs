//! GeoClue2 client behind a trait. Tests use [`FakeGeo`]; the daemon uses
//! [`DbusGeo`], which talks to the system bus and is never constructed in
//! unit tests.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use dbus::blocking::stdintf::org_freedesktop_dbus::Properties;
use dbus::blocking::Connection;
use dbus::message::MatchRule;
use dbus::Path;

use crate::gnss::protocol::Fix;

pub const GC_BUS: &str = "org.freedesktop.GeoClue2";
const MANAGER_PATH: &str = "/org/freedesktop/GeoClue2/Manager";
const MANAGER_IFACE: &str = "org.freedesktop.GeoClue2.Manager";
const CLIENT_IFACE: &str = "org.freedesktop.GeoClue2.Client";
const LOC_IFACE: &str = "org.freedesktop.GeoClue2.Location";
const TIMEOUT: Duration = Duration::from_secs(10);

/// What the state machine asks GeoClue to do when demand becomes active.
#[derive(Clone, Debug, PartialEq)]
pub struct StartParams {
    pub desktop_id: String,
    pub accuracy_level: u32,
    pub time_threshold_s: u32,
    pub distance_threshold: u32,
}

pub trait GeoClueControl {
    fn start(&mut self, params: &StartParams) -> Result<(), String>;
    fn update_time_threshold(&mut self, seconds: u32) -> Result<(), String>;
    fn stop(&mut self) -> Result<(), String>;
}

/// Records calls. `fail_next_start` makes the following `start` return an error
/// once, so the state machine's retry path can be tested without D-Bus.
#[derive(Clone, Debug, Default)]
pub struct FakeGeo {
    pub running: bool,
    pub starts: Vec<StartParams>,
    pub thresholds: Vec<u32>,
    pub stops: usize,
    pub fail_next_start: bool,
}

impl GeoClueControl for FakeGeo {
    fn start(&mut self, params: &StartParams) -> Result<(), String> {
        if self.fail_next_start {
            self.fail_next_start = false;
            return Err("fake start failed".into());
        }
        self.running = true;
        self.starts.push(params.clone());
        Ok(())
    }

    fn update_time_threshold(&mut self, seconds: u32) -> Result<(), String> {
        if !self.running {
            return Err("update while stopped".into());
        }
        self.thresholds.push(seconds);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        if !self.running {
            return Err("stop while stopped".into());
        }
        self.running = false;
        self.stops += 1;
        Ok(())
    }
}

fn sane(v: Option<f64>) -> Option<f64> {
    v.filter(|x| x.is_finite() && x.abs() < 1.0e100)
}

fn accuracy_m(v: Option<f64>) -> f64 {
    match sane(v) {
        Some(a) if a >= 0.0 => a,
        _ => 50.0,
    }
}

fn unix_ms_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn read_fix(conn: &Connection, loc: &Path<'static>) -> Option<Fix> {
    if loc.is_empty() || &*loc == "/" {
        return None;
    }
    let p = conn.with_proxy(GC_BUS, loc.clone(), TIMEOUT);
    let lat: f64 = p.get(LOC_IFACE, "Latitude").ok()?;
    let lon: f64 = p.get(LOC_IFACE, "Longitude").ok()?;
    if !lat.is_finite()
        || !lon.is_finite()
        || !(-90.0..=90.0).contains(&lat)
        || !(-180.0..=180.0).contains(&lon)
    {
        return None;
    }
    let acc = accuracy_m(p.get(LOC_IFACE, "Accuracy").ok());
    let alt = sane(p.get(LOC_IFACE, "Altitude").ok());
    let speed = sane(p.get(LOC_IFACE, "Speed").ok()).filter(|s| *s >= 0.0);
    let bearing = sane(p.get(LOC_IFACE, "Heading").ok()).filter(|h| *h >= 0.0);
    let description: String = p.get(LOC_IFACE, "Description").unwrap_or_default();
    Some(Fix {
        lat,
        lon,
        acc_m: acc,
        alt_m: alt,
        speed_mps: speed,
        bearing_deg: bearing,
        unix_ms: unix_ms_now(),
        description,
    })
}

/// Live GeoClue client. Created on the first `start` and kept for the life of
/// the process. `Stop()` does not drop the bus connection: GeoClue would
/// destroy the client object, and the next `GetClient` is cheaper on the
/// same connection anyway. Closing the connection (process exit) drops the
/// client, which stops GNSS.
pub struct DbusGeo {
    conn: Connection,
    client_path: Option<Path<'static>>,
    matched: bool,
    running: bool,
    fix_tx: std::sync::mpsc::Sender<Fix>,
}

impl DbusGeo {
    pub fn connect(fix_tx: std::sync::mpsc::Sender<Fix>) -> Result<Self, String> {
        let conn = Connection::new_system().map_err(|e| e.to_string())?;
        Ok(Self {
            conn,
            client_path: None,
            matched: false,
            running: false,
            fix_tx,
        })
    }

    pub fn is_running(&self) -> bool {
        self.running
    }

    /// Dispatch queued bus messages. Callers that need prompt `Stop` should
    /// pass a short timeout; the daemon uses this only while a client is
    /// started, so an idle phone is not woken by it.
    pub fn pump(&self, timeout: Duration) -> Result<(), String> {
        self.conn
            .process(timeout)
            .map(|_| ())
            .map_err(|e| e.to_string())
    }

    fn ensure_client(&mut self) -> Result<Path<'static>, String> {
        if let Some(path) = &self.client_path {
            return Ok(path.clone());
        }
        let mgr = self.conn.with_proxy(GC_BUS, MANAGER_PATH, TIMEOUT);
        let (path,): (Path<'static>,) = mgr
            .method_call(MANAGER_IFACE, "GetClient", ())
            .map_err(|e| e.to_string())?;
        if !self.matched {
            let tx = self.fix_tx.clone();
            let rule =
                MatchRule::new_signal(CLIENT_IFACE, "LocationUpdated").with_path(path.clone());
            self.conn
                .add_match(
                    rule,
                    move |(_old, new): (Path<'static>, Path<'static>),
                          c: &Connection,
                          _msg: &dbus::Message| {
                        match read_fix(c, &new) {
                            Some(fix) => {
                                let _ = tx.send(fix);
                            }
                            None => eprintln!("GNSS ignoring invalid GeoClue location"),
                        }
                        true
                    },
                )
                .map_err(|e| e.to_string())?;
            self.matched = true;
        }
        self.client_path = Some(path.clone());
        Ok(path)
    }
}

impl GeoClueControl for DbusGeo {
    fn start(&mut self, params: &StartParams) -> Result<(), String> {
        let path = self.ensure_client()?;
        let client = self.conn.with_proxy(GC_BUS, path, TIMEOUT);
        client
            .set(CLIENT_IFACE, "DesktopId", params.desktop_id.clone())
            .map_err(|e| e.to_string())?;
        client
            .set(
                CLIENT_IFACE,
                "RequestedAccuracyLevel",
                params.accuracy_level,
            )
            .map_err(|e| e.to_string())?;
        client
            .set(CLIENT_IFACE, "DistanceThreshold", params.distance_threshold)
            .map_err(|e| e.to_string())?;
        client
            .set(CLIENT_IFACE, "TimeThreshold", params.time_threshold_s)
            .map_err(|e| e.to_string())?;
        let _: () = client
            .method_call(CLIENT_IFACE, "Start", ())
            .map_err(|e| e.to_string())?;
        self.running = true;
        eprintln!(
            "GEOCLUE_START level={} time_threshold_s={} distance_threshold={} desktop_id={}",
            params.accuracy_level,
            params.time_threshold_s,
            params.distance_threshold,
            params.desktop_id
        );
        Ok(())
    }

    fn update_time_threshold(&mut self, seconds: u32) -> Result<(), String> {
        let path = self
            .client_path
            .clone()
            .ok_or_else(|| "no GeoClue client".to_string())?;
        let client = self.conn.with_proxy(GC_BUS, path, TIMEOUT);
        client
            .set(CLIENT_IFACE, "TimeThreshold", seconds)
            .map_err(|e| e.to_string())?;
        eprintln!("GEOCLUE_THRESHOLD s={seconds}");
        Ok(())
    }

    fn stop(&mut self) -> Result<(), String> {
        let Some(path) = self.client_path.clone() else {
            self.running = false;
            return Ok(());
        };
        let client = self.conn.with_proxy(GC_BUS, path, TIMEOUT);
        // One retry: a single lost reply should not leave ModemManager GNSS up.
        let mut last = None;
        for attempt in 0..2 {
            let result: Result<(), dbus::Error> = client.method_call(CLIENT_IFACE, "Stop", ());
            match result {
                Ok(()) => {
                    self.running = false;
                    eprintln!("GEOCLUE_STOP");
                    return Ok(());
                }
                Err(e) => {
                    if attempt == 0 {
                        eprintln!("GNSS GeoClue Stop failed, retrying: {e}");
                    }
                    last = Some(e.to_string());
                }
            }
        }
        Err(last.unwrap_or_else(|| "GeoClue Stop failed".into()))
    }
}

/// Connects to the bus on the first [`GeoClueControl::start`].
pub struct LazyDbus {
    inner: Option<DbusGeo>,
    fix_tx: std::sync::mpsc::Sender<Fix>,
}

impl LazyDbus {
    pub fn new(fix_tx: std::sync::mpsc::Sender<Fix>) -> Self {
        Self {
            inner: None,
            fix_tx,
        }
    }

    pub fn is_running(&self) -> bool {
        self.inner.as_ref().is_some_and(|g| g.is_running())
    }

    pub fn pump(&self, timeout: Duration) -> Result<(), String> {
        if let Some(g) = &self.inner {
            if g.is_running() {
                return g.pump(timeout);
            }
        }
        Ok(())
    }
}

impl GeoClueControl for LazyDbus {
    fn start(&mut self, params: &StartParams) -> Result<(), String> {
        if self.inner.is_none() {
            self.inner = Some(DbusGeo::connect(self.fix_tx.clone())?);
        }
        self.inner.as_mut().expect("just connected").start(params)
    }

    fn update_time_threshold(&mut self, seconds: u32) -> Result<(), String> {
        self.inner
            .as_mut()
            .ok_or_else(|| "no GeoClue client".to_string())?
            .update_time_threshold(seconds)
    }

    fn stop(&mut self) -> Result<(), String> {
        match self.inner.as_mut() {
            Some(g) => g.stop(),
            None => Ok(()),
        }
    }
}
