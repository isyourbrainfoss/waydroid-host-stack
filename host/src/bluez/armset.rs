//! Kernel LE auto-connect entries, reference-counted, plus a "held" arm per
//! known car while the guest HAL keepalive is attached (FP5, 2026-12-01).
//!
//! Field data (1 Dec 16:20): the guest HAL closes its passive-wait socket
//! routinely (~120 times per boot: the Android stack cancels and later
//! re-issues its background LE Create Connection). Each close dropped the
//! wait and with it the kernel auto-connect entry (MGMT Remove Device). The
//! stack re-issued 314 s later, and only because the Tesla app was opened,
//! so the car could not reconnect in that gap.
//!
//! The kernel list is not reference counted (one Remove Device clears the
//! entry whoever added it), so every user goes through [`ArmSet`]:
//!  * a passive wait takes one reference while it waits (and until GATT
//!    resolves after a kernel auto-connect), as before;
//!  * while a guest keepalive is attached and the adapter is powered, the
//!    peer of a passive wait is also *held* (one extra reference) so the
//!    entry survives the routine socket closes, like the controller accept
//!    list on a real Android phone (autoConnect stays until the app
//!    disconnects);
//!  * the held reference is dropped when the keepalive is lost (Waydroid
//!    stopped / HAL gone), Bluetooth is turned off (host adapter or guest),
//!    the guest disconnects that peer explicitly, or the bridge stops.
//!
//! Pure bookkeeping over a backend trait, unit tested with a fake backend.

use std::collections::HashMap;
use std::sync::Mutex;

use super::mgmt::{self, MgmtError};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ArmKey {
    pub index: u16,
    /// Little-endian bdaddr (mgmt order).
    pub addr: [u8; 6],
    pub addr_type: u8,
}

/// Kernel side (MGMT Add/Remove Device); faked in tests.
pub trait ArmBackend: Send + Sync {
    fn add(&self, key: &ArmKey) -> Result<(), MgmtError>;
    fn remove(&self, key: &ArmKey) -> Result<(), MgmtError>;
}

pub struct MgmtBackend;

impl ArmBackend for MgmtBackend {
    fn add(&self, key: &ArmKey) -> Result<(), MgmtError> {
        mgmt::add_auto_connect(key.index, key.addr, key.addr_type)
    }
    fn remove(&self, key: &ArmKey) -> Result<(), MgmtError> {
        mgmt::remove_device(key.index, key.addr, key.addr_type)
    }
}

#[derive(Default)]
struct State {
    refs: HashMap<ArmKey, usize>,
    /// Held arms: peer id (upper-case address) -> key.
    held: HashMap<String, ArmKey>,
    keepalive: usize,
    host_powered: bool,
    guest_on: bool,
}

pub struct ArmSet<B: ArmBackend> {
    backend: B,
    state: Mutex<State>,
}

impl<B: ArmBackend> ArmSet<B> {
    pub fn new(backend: B, host_powered: bool) -> Self {
        Self {
            backend,
            state: Mutex::new(State {
                host_powered,
                guest_on: true,
                ..Default::default()
            }),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn acquire_locked(&self, st: &mut State, key: ArmKey) -> Result<(), MgmtError> {
        // Add Device is idempotent in the kernel; re-adding on every acquire
        // also re-creates an entry someone else removed meanwhile.
        self.backend.add(&key)?;
        *st.refs.entry(key).or_insert(0) += 1;
        Ok(())
    }

    fn release_locked(&self, st: &mut State, key: ArmKey) {
        let last = match st.refs.get_mut(&key) {
            Some(n) if *n > 1 => {
                *n -= 1;
                false
            }
            Some(_) => {
                st.refs.remove(&key);
                true
            }
            None => false,
        };
        if last {
            if let Err(e) = self.backend.remove(&key) {
                tracing::warn!(error = %e, "passive auto-connect: disarm failed");
            }
        }
    }

    /// Take one reference (kernel entry added if needed).
    pub fn acquire(&self, key: ArmKey) -> Result<(), MgmtError> {
        let mut st = self.lock();
        self.acquire_locked(&mut st, key)
    }

    /// Drop one reference (kernel entry removed with the last one).
    pub fn release(&self, key: ArmKey) {
        let mut st = self.lock();
        self.release_locked(&mut st, key);
    }

    fn may_hold(st: &State) -> bool {
        st.keepalive > 0 && st.host_powered && st.guest_on
    }

    /// Hold `id`'s entry across passive-wait cancels. Only while a keepalive
    /// is attached and Bluetooth is on. Returns true if newly held.
    pub fn hold(&self, id: &str, key: ArmKey) -> bool {
        let mut st = self.lock();
        if !Self::may_hold(&st) {
            return false;
        }
        let id = id.to_ascii_uppercase();
        if let Some(old) = st.held.get(&id).copied() {
            if old == key {
                return false;
            }
            // Same peer, other address type / adapter: replace.
            st.held.remove(&id);
            self.release_locked(&mut st, old);
        }
        match self.acquire_locked(&mut st, key) {
            Ok(()) => {
                st.held.insert(id, key);
                true
            }
            Err(e) => {
                tracing::warn!(error = %e, "auto-connect hold failed");
                false
            }
        }
    }

    /// Stop holding `id` (guest disconnected it). True if it was held.
    pub fn unhold(&self, id: &str) -> bool {
        let mut st = self.lock();
        match st.held.remove(&id.to_ascii_uppercase()) {
            Some(key) => {
                self.release_locked(&mut st, key);
                true
            }
            None => false,
        }
    }

    pub fn is_held(&self, id: &str) -> bool {
        self.lock().held.contains_key(&id.to_ascii_uppercase())
    }

    #[cfg(test)]
    pub fn held_count(&self) -> usize {
        self.lock().held.len()
    }

    /// Drop every held arm; returns how many there were.
    pub fn release_all_held(&self) -> usize {
        let mut st = self.lock();
        let keys: Vec<ArmKey> = st.held.drain().map(|(_, k)| k).collect();
        for k in &keys {
            self.release_locked(&mut st, *k);
        }
        keys.len()
    }

    /// Keepalive count changed; 0 releases all held arms (returned count).
    pub fn set_keepalive(&self, n: usize) -> usize {
        self.lock().keepalive = n;
        if n == 0 {
            self.release_all_held()
        } else {
            0
        }
    }

    /// Host adapter Powered changed; off releases all held arms.
    pub fn set_host_powered(&self, on: bool) -> usize {
        self.lock().host_powered = on;
        if on {
            0
        } else {
            self.release_all_held()
        }
    }

    /// Guest Bluetooth on/off (soft-disable); off releases all held arms.
    pub fn set_guest_on(&self, on: bool) -> usize {
        self.lock().guest_on = on;
        if on {
            0
        } else {
            self.release_all_held()
        }
    }

    #[cfg(test)]
    fn refs(&self, key: &ArmKey) -> usize {
        self.lock().refs.get(key).copied().unwrap_or(0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    /// Fake kernel: models the real (non-counted) auto-connect list.
    #[derive(Default)]
    struct Fake {
        list: Mutex<std::collections::HashSet<ArmKey>>,
        adds: Mutex<usize>,
        removes: Mutex<usize>,
        fail_add: Mutex<bool>,
    }
    impl Fake {
        fn armed(&self, k: &ArmKey) -> bool {
            self.list.lock().unwrap().contains(k)
        }
    }
    impl ArmBackend for Arc<Fake> {
        fn add(&self, key: &ArmKey) -> Result<(), MgmtError> {
            if *self.fail_add.lock().unwrap() {
                return Err(MgmtError::Status(0x14));
            }
            *self.adds.lock().unwrap() += 1;
            self.list.lock().unwrap().insert(*key);
            Ok(())
        }
        fn remove(&self, key: &ArmKey) -> Result<(), MgmtError> {
            *self.removes.lock().unwrap() += 1;
            self.list.lock().unwrap().remove(key);
            Ok(())
        }
    }

    const CAR: &str = "aa:bb:cc:dd:ee:01";
    const K: ArmKey = ArmKey {
        index: 0,
        addr: [1, 0xEE, 0xDD, 0xCC, 0xBB, 0xAA],
        addr_type: 1,
    };

    fn set() -> (Arc<Fake>, ArmSet<Arc<Fake>>) {
        let f = Arc::new(Fake::default());
        (f.clone(), ArmSet::new(f, true))
    }

    /// Regression for 1 Dec 16:20: passive wait armed, keepalive attached,
    /// the guest closes the wait socket -> the kernel entry must stay.
    #[test]
    fn routine_wait_cancel_keeps_car_armed_while_keepalive() {
        let (f, s) = set();
        s.set_keepalive(1);
        s.acquire(K).unwrap(); // passive wait
        assert!(s.hold(CAR, K));
        s.release(K); // socket closed -> wait dropped
        assert!(f.armed(&K), "car must stay on the kernel auto-connect list");
        assert_eq!(*f.removes.lock().unwrap(), 0);
        // 121 routine cancel/re-issue cycles: still armed, no Remove Device.
        for _ in 0..121 {
            s.acquire(K).unwrap();
            assert!(!s.hold(CAR, K));
            s.release(K);
        }
        assert!(f.armed(&K));
        assert_eq!(*f.removes.lock().unwrap(), 0);
        assert_eq!(s.refs(&K), 1);
    }

    #[test]
    fn without_keepalive_behaviour_is_unchanged() {
        let (f, s) = set();
        s.acquire(K).unwrap();
        assert!(!s.hold(CAR, K));
        s.release(K);
        assert!(!f.armed(&K));
        assert_eq!(*f.removes.lock().unwrap(), 1);
    }

    #[test]
    fn keepalive_lost_disarms() {
        let (f, s) = set();
        s.set_keepalive(1);
        s.acquire(K).unwrap();
        s.hold(CAR, K);
        s.release(K);
        // reattach overlap: 2 then 1 keeps it
        s.set_keepalive(2);
        s.set_keepalive(1);
        assert!(f.armed(&K));
        assert_eq!(s.set_keepalive(0), 1);
        assert!(!f.armed(&K));
        assert!(!s.is_held(CAR));
        // no hold without keepalive afterwards
        s.acquire(K).unwrap();
        assert!(!s.hold(CAR, K));
        s.release(K);
        assert!(!f.armed(&K));
    }

    #[test]
    fn bluetooth_off_disarms_and_blocks_new_holds() {
        let (f, s) = set();
        s.set_keepalive(1);
        s.acquire(K).unwrap();
        s.hold(CAR, K);
        s.release(K);
        assert_eq!(s.set_host_powered(false), 1);
        assert!(!f.armed(&K));
        assert!(!s.hold(CAR, K));
        s.set_host_powered(true);
        assert!(s.hold(CAR, K));
        assert!(f.armed(&K));
        assert_eq!(s.set_guest_on(false), 1);
        assert!(!f.armed(&K));
        assert!(!s.hold(CAR, K));
        s.set_guest_on(true);
        assert!(s.hold(CAR, K));
    }

    #[test]
    fn held_entry_survives_wait_release_while_waiting() {
        // Wait active + held: releasing the hold keeps the wait's entry.
        let (f, s) = set();
        s.set_keepalive(1);
        s.acquire(K).unwrap();
        s.hold(CAR, K);
        assert!(s.unhold(CAR));
        assert!(f.armed(&K), "pending wait still needs the entry");
        s.release(K);
        assert!(!f.armed(&K));
    }

    #[test]
    fn explicit_guest_disconnect_unholds() {
        let (f, s) = set();
        s.set_keepalive(1);
        s.acquire(K).unwrap();
        s.hold(CAR, K);
        s.release(K);
        assert!(s.unhold(&CAR.to_ascii_uppercase()));
        assert!(!f.armed(&K));
        assert!(!s.unhold(CAR));
    }

    #[test]
    fn failed_add_is_not_counted() {
        let (f, s) = set();
        s.set_keepalive(1);
        *f.fail_add.lock().unwrap() = true;
        assert!(s.acquire(K).is_err());
        assert!(!s.hold(CAR, K));
        assert_eq!(s.refs(&K), 0);
        assert_eq!(s.held_count(), 0);
    }

    #[test]
    fn hold_replaces_changed_address_type() {
        let (f, s) = set();
        s.set_keepalive(1);
        let k2 = ArmKey { addr_type: 2, ..K };
        assert!(s.hold(CAR, K));
        assert!(s.hold(CAR, k2));
        assert!(!f.armed(&K));
        assert!(f.armed(&k2));
        assert_eq!(s.held_count(), 1);
    }
}
