//! Demand state machine.
//!
//! Wanted means the guest is connected, the container is not frozen, and the
//! latest demand says a provider request is active. Wanted → `Start` at
//! accuracy level 8 (EXACT) with `TimeThreshold = max(1, interval_ms/1000)`
//! seconds and `DistanceThreshold = 0`.
//!
//! Not wanted (demand inactive, guest disconnect, or container frozen) arms a
//! linger timer. `Stop` runs when the timer elapses. Demand that returns
//! before then cancels the linger and leaves the client running. Freeze does
//! not keep the client up just because a request is still pending: after the
//! linger, GNSS is stopped until the container thaws.

use std::time::Duration;

use crate::gnss::geoclue::{GeoClueControl, StartParams};
use crate::gnss::protocol::Demand;

/// `TimeThreshold` in seconds. GeoClue's minimum useful period here is 1s;
/// sub-second Android intervals still map to 1.
pub fn time_threshold_s(interval_ms: u64) -> u32 {
    let secs = interval_ms / 1000;
    if secs == 0 {
        1
    } else {
        u32::try_from(secs).unwrap_or(u32::MAX)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum GeoCommand {
    Start(StartParams),
    UpdateThreshold { time_threshold_s: u32 },
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum FsmEvent {
    Connected,
    Disconnected,
    Demand(Demand),
    /// `true` = container frozen.
    SetFrozen(bool),
    LingerElapsed,
    /// Re-evaluate after a failed `Start`, without changing inputs.
    Reconcile,
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Stopped,
    Running { threshold_s: u32 },
    Lingering { threshold_s: u32, until_ms: u64 },
}

pub struct DemandFsm {
    phase: Phase,
    demand: Demand,
    connected: bool,
    frozen: bool,
    linger_ms: u64,
    accuracy_level: u32,
    desktop_id: String,
}

impl DemandFsm {
    pub fn new(linger: Duration, accuracy_level: u32, desktop_id: impl Into<String>) -> Self {
        Self {
            phase: Phase::Stopped,
            demand: Demand::INACTIVE,
            connected: false,
            frozen: false,
            linger_ms: linger.as_millis() as u64,
            accuracy_level,
            desktop_id: desktop_id.into(),
        }
    }

    pub fn linger_deadline_ms(&self) -> Option<u64> {
        match self.phase {
            Phase::Lingering { until_ms, .. } => Some(until_ms),
            _ => None,
        }
    }

    pub fn is_running_phase(&self) -> bool {
        matches!(self.phase, Phase::Running { .. } | Phase::Lingering { .. })
    }

    /// `Start` failed after the machine had already moved to Running.
    pub fn note_stopped(&mut self) {
        self.phase = Phase::Stopped;
    }

    /// `Stop` failed after the machine had already moved to Stopped. Arm an
    /// already-due linger so the next elapsed/reconcile tries `Stop` again.
    pub fn note_linger_due(&mut self) {
        self.phase = Phase::Lingering {
            threshold_s: 1,
            until_ms: 0,
        };
    }

    fn wanted(&self) -> bool {
        self.connected && !self.frozen && self.demand.active
    }

    pub fn handle(&mut self, ev: FsmEvent, now_ms: u64) -> Vec<GeoCommand> {
        match ev {
            FsmEvent::Connected => self.connected = true,
            FsmEvent::Disconnected => self.connected = false,
            FsmEvent::Demand(d) => self.demand = d,
            FsmEvent::SetFrozen(frozen) => self.frozen = frozen,
            FsmEvent::LingerElapsed | FsmEvent::Reconcile => {}
        }
        self.reconcile(now_ms)
    }

    fn reconcile(&mut self, now_ms: u64) -> Vec<GeoCommand> {
        let want = self.wanted();
        let threshold = time_threshold_s(self.demand.interval_ms);
        match self.phase.clone() {
            Phase::Stopped => {
                if want {
                    self.phase = Phase::Running {
                        threshold_s: threshold,
                    };
                    vec![GeoCommand::Start(self.start_params(threshold))]
                } else {
                    Vec::new()
                }
            }
            Phase::Running { threshold_s: cur } => {
                if !want {
                    self.phase = Phase::Lingering {
                        threshold_s: cur,
                        until_ms: now_ms.saturating_add(self.linger_ms),
                    };
                    Vec::new()
                } else if cur != threshold {
                    self.phase = Phase::Running {
                        threshold_s: threshold,
                    };
                    vec![GeoCommand::UpdateThreshold {
                        time_threshold_s: threshold,
                    }]
                } else {
                    Vec::new()
                }
            }
            Phase::Lingering {
                threshold_s: cur,
                until_ms,
            } => {
                if want {
                    self.phase = Phase::Running {
                        threshold_s: threshold,
                    };
                    if cur != threshold {
                        vec![GeoCommand::UpdateThreshold {
                            time_threshold_s: threshold,
                        }]
                    } else {
                        Vec::new()
                    }
                } else if now_ms >= until_ms {
                    self.phase = Phase::Stopped;
                    vec![GeoCommand::Stop]
                } else {
                    Vec::new()
                }
            }
        }
    }

    fn start_params(&self, threshold: u32) -> StartParams {
        StartParams {
            desktop_id: self.desktop_id.clone(),
            accuracy_level: self.accuracy_level,
            time_threshold_s: threshold,
            distance_threshold: 0,
        }
    }
}

/// Applies FSM commands to a [`GeoClueControl`]. On `Start` failure the phase
/// is put back to Stopped so a later [`FsmEvent::Reconcile`] retries.
pub struct Controller<G: GeoClueControl> {
    pub fsm: DemandFsm,
    pub geo: G,
}

impl<G: GeoClueControl> Controller<G> {
    pub fn new(
        geo: G,
        linger: Duration,
        accuracy_level: u32,
        desktop_id: impl Into<String>,
    ) -> Self {
        Self {
            fsm: DemandFsm::new(linger, accuracy_level, desktop_id),
            geo,
        }
    }

    pub fn handle(&mut self, ev: FsmEvent, now_ms: u64) -> Result<(), String> {
        let cmds = self.fsm.handle(ev, now_ms);
        for cmd in cmds {
            self.apply(cmd)?;
        }
        Ok(())
    }

    fn apply(&mut self, cmd: GeoCommand) -> Result<(), String> {
        match cmd {
            GeoCommand::Start(p) => {
                if let Err(e) = self.geo.start(&p) {
                    self.fsm.note_stopped();
                    return Err(e);
                }
            }
            GeoCommand::UpdateThreshold { time_threshold_s } => {
                self.geo.update_time_threshold(time_threshold_s)?;
            }
            GeoCommand::Stop => {
                if let Err(e) = self.geo.stop() {
                    self.fsm.note_linger_due();
                    return Err(e);
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gnss::geoclue::FakeGeo;

    fn ctrl() -> Controller<FakeGeo> {
        Controller::new(
            FakeGeo::default(),
            Duration::from_secs(10),
            8,
            "waydroid-gps-forward",
        )
    }

    fn active(interval_ms: u64, gps: bool) -> FsmEvent {
        FsmEvent::Demand(Demand {
            active: true,
            interval_ms,
            gps,
        })
    }

    fn arm(c: &mut Controller<FakeGeo>, interval_ms: u64) {
        c.handle(FsmEvent::Connected, 0).unwrap();
        c.handle(active(interval_ms, true), 0).unwrap();
    }

    #[test]
    fn interval_maps_to_time_threshold() {
        assert_eq!(time_threshold_s(0), 1);
        assert_eq!(time_threshold_s(1), 1);
        assert_eq!(time_threshold_s(999), 1);
        assert_eq!(time_threshold_s(1000), 1);
        assert_eq!(time_threshold_s(1500), 1);
        assert_eq!(time_threshold_s(2000), 2);
        assert_eq!(time_threshold_s(5000), 5);
        assert_eq!(time_threshold_s(u64::MAX), u32::MAX);
    }

    #[test]
    fn starts_on_active_at_exact_accuracy() {
        let mut c = ctrl();
        c.handle(FsmEvent::Connected, 0).unwrap();
        assert!(!c.geo.running, "connect alone does not start GNSS");
        c.handle(active(5000, true), 10).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.starts.len(), 1);
        assert_eq!(c.geo.starts[0].accuracy_level, 8);
        assert_eq!(c.geo.starts[0].distance_threshold, 0);
        assert_eq!(c.geo.starts[0].time_threshold_s, 5);
        assert_eq!(c.geo.starts[0].desktop_id, "waydroid-gps-forward");
        assert_eq!(c.geo.stops, 0);
        // Same demand again does not restart.
        c.handle(active(5000, true), 20).unwrap();
        assert_eq!(c.geo.starts.len(), 1);
    }

    #[test]
    fn network_only_demand_still_starts_exact() {
        let mut c = ctrl();
        c.handle(FsmEvent::Connected, 0).unwrap();
        c.handle(active(1000, false), 0).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.starts[0].accuracy_level, 8);
        assert_eq!(c.geo.starts[0].time_threshold_s, 1);
    }

    #[test]
    fn inactive_lingers_then_stops() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::Demand(Demand::INACTIVE), 1_000).unwrap();
        assert!(c.geo.running, "still up during linger");
        assert_eq!(c.fsm.linger_deadline_ms(), Some(11_000));
        c.handle(FsmEvent::LingerElapsed, 10_999).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.stops, 0);
        c.handle(FsmEvent::LingerElapsed, 11_000).unwrap();
        assert!(!c.geo.running);
        assert_eq!(c.geo.stops, 1);
    }

    #[test]
    fn demand_during_linger_cancels_stop() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::Demand(Demand::INACTIVE), 1_000).unwrap();
        c.handle(active(2000, true), 5_000).unwrap();
        assert!(c.fsm.linger_deadline_ms().is_none());
        assert_eq!(c.geo.stops, 0);
        assert_eq!(c.geo.starts.len(), 1, "client was not restarted");
        assert_eq!(c.geo.thresholds, vec![2]);
        c.handle(FsmEvent::LingerElapsed, 11_000).unwrap();
        assert!(c.geo.running);
    }

    #[test]
    fn threshold_updates_without_restart() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(active(5_000, true), 50).unwrap();
        assert_eq!(c.geo.starts.len(), 1);
        assert_eq!(c.geo.thresholds, vec![5]);
        c.handle(active(500, true), 60).unwrap();
        assert_eq!(c.geo.thresholds, vec![5, 1]);
    }

    #[test]
    fn disconnect_forces_stop_after_linger() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::Disconnected, 2_000).unwrap();
        assert!(c.geo.running);
        // A stale active demand must not keep GNSS up once the guest is gone.
        c.handle(active(1000, true), 3_000).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.stops, 0);
        c.handle(FsmEvent::LingerElapsed, 12_000).unwrap();
        assert!(!c.geo.running);
        assert_eq!(c.geo.stops, 1);
        // Still disconnected: further demand does not start.
        c.handle(active(1000, true), 13_000).unwrap();
        assert!(!c.geo.running);
    }

    #[test]
    fn reconnect_during_linger_keeps_client() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::Disconnected, 1_000).unwrap();
        c.handle(FsmEvent::Connected, 2_000).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.stops, 0);
        assert_eq!(c.geo.starts.len(), 1);
        assert!(c.fsm.linger_deadline_ms().is_none());
    }

    #[test]
    fn frozen_forces_stop_even_if_request_pending() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::SetFrozen(true), 5_000).unwrap();
        assert!(c.geo.running, "linger first");
        // Demand is still active. Freeze wins.
        c.handle(active(1000, true), 6_000).unwrap();
        assert_eq!(c.geo.stops, 0);
        c.handle(FsmEvent::LingerElapsed, 15_000).unwrap();
        assert!(!c.geo.running);
        assert_eq!(c.geo.stops, 1);
        // Still frozen: do not restart.
        c.handle(active(1000, true), 16_000).unwrap();
        assert!(!c.geo.running);
        // Thaw with demand still active starts again.
        c.handle(FsmEvent::SetFrozen(false), 17_000).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.starts.len(), 2);
        assert_eq!(c.geo.starts[1].accuracy_level, 8);
    }

    #[test]
    fn thaw_during_linger_cancels_stop() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::SetFrozen(true), 1_000).unwrap();
        c.handle(FsmEvent::SetFrozen(false), 2_000).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.stops, 0);
        assert!(c.fsm.linger_deadline_ms().is_none());
    }

    #[test]
    fn failed_start_retries_on_reconcile() {
        let mut c = ctrl();
        c.geo.fail_next_start = true;
        c.handle(FsmEvent::Connected, 0).unwrap();
        let err = c.handle(active(1000, true), 0).unwrap_err();
        assert!(err.contains("fake start"));
        assert!(!c.geo.running);
        assert!(!c.fsm.is_running_phase());
        c.handle(FsmEvent::Reconcile, 5_000).unwrap();
        assert!(c.geo.running);
        assert_eq!(c.geo.starts.len(), 1);
    }

    #[test]
    fn does_not_reset_linger_on_repeat_inactive() {
        let mut c = ctrl();
        arm(&mut c, 1000);
        c.handle(FsmEvent::Demand(Demand::INACTIVE), 1_000).unwrap();
        c.handle(FsmEvent::Demand(Demand::INACTIVE), 9_000).unwrap();
        assert_eq!(c.fsm.linger_deadline_ms(), Some(11_000));
        c.handle(FsmEvent::LingerElapsed, 11_000).unwrap();
        assert_eq!(c.geo.stops, 1);
    }
}
