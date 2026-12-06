//! On-demand GNSS: line protocol, demand state machine, cgroup freeze parsing,
//! and the GeoClue client behind a trait.

pub mod cgroup;
pub mod demand;
pub mod geoclue;
pub mod protocol;

pub use cgroup::{cgroup_events_from_proc, parse_cgroup_events, parse_freeze_file};
pub use demand::{time_threshold_s, Controller, DemandFsm, FsmEvent, GeoCommand};
pub use geoclue::{FakeGeo, GeoClueControl, StartParams};
pub use protocol::{fix_is_fresh, format_compat_line, format_demand, format_fix_line, Demand, Fix};
