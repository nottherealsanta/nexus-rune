//! Process-wide exclusive microphone ownership for native Rune.
//!
//! Dictation, the recorder and the Manager's live call share one owner, so two
//! features can never open the input device at once. A low-priority wake-word
//! listener (not yet implemented) can hold [`MicOwner::Wake`]: any other owner
//! asks it to stop and waits a bounded time for it to release the device, and a
//! wake acquire fails while another owner holds it. The device must not be
//! opened unless [`acquire`] returns a guard; hold the guard for the whole
//! capture lifetime.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long another owner waits for a preempted wake holder to release the mic.
pub const WAKE_RELEASE_TIMEOUT: Duration = Duration::from_millis(500);

/// The features that can hold the microphone. The first three are exclusive
/// with each other; `Wake` is lowest priority and can be preempted by any of
/// them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicOwner {
    Dictation,
    Recorder,
    ManagerLive,
    Wake,
}

impl MicOwner {
    pub fn label(self) -> &'static str {
        match self {
            Self::Dictation => "dictation",
            Self::Recorder => "the recorder",
            Self::ManagerLive => "the Manager call",
            Self::Wake => "the wake-word listener",
        }
    }
}

struct Held {
    owner: MicOwner,
    generation: u64,
    stop: Option<Box<dyn FnOnce() + Send>>,
    stop_requested: bool,
}

struct State {
    held: Option<Held>,
    released: u64,
}

impl State {
    const fn new() -> Self {
        Self { held: None, released: 0 }
    }
}

static MIC: Mutex<State> = Mutex::new(State::new());
static MIC_FREED: Condvar = Condvar::new();
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn lock_state() -> MutexGuard<'static, State> {
    MIC.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn in_use(owner: MicOwner) -> String {
    format!("The microphone is already in use by {}.", owner.label())
}

fn install(state: &mut State, owner: MicOwner) -> MicGuard {
    let generation = NEXT_GENERATION.fetch_add(1, Ordering::Relaxed);
    state.held = Some(Held { owner, generation, stop: None, stop_requested: false });
    MicGuard { owner, generation }
}

/// RAII microphone ownership. Drop releases only the exact generation it
/// acquired, so a delayed or stale guard can never free a newer owner.
#[must_use = "dropping the guard releases the microphone immediately"]
pub struct MicGuard {
    owner: MicOwner,
    generation: u64,
}

impl MicGuard {
    pub fn owner(&self) -> MicOwner {
        self.owner
    }

    /// Register the stop callback on a `Wake` guard. Acquiring any other owner
    /// invokes it to ask the wake holder to stop; the wake holder must drop its
    /// guard in response (within [`WAKE_RELEASE_TIMEOUT`]). Returns false if
    /// this guard is not the current wake owner. If preemption was already
    /// requested before the callback was registered, the callback runs
    /// immediately.
    pub fn set_stop_callback<F>(&self, stop: F) -> bool
    where
        F: FnOnce() + Send + 'static,
    {
        if self.owner != MicOwner::Wake { return false; }
        let mut callback: Option<Box<dyn FnOnce() + Send>> = Some(Box::new(stop));
        let invoke_now = {
            let mut state = lock_state();
            let Some(held) = state.held.as_mut() else { return false; };
            if held.generation != self.generation || held.owner != MicOwner::Wake { return false; }
            if held.stop_requested { true } else { held.stop = callback.take(); false }
        };
        if invoke_now && let Some(stop) = callback { stop(); }
        true
    }
}

impl Drop for MicGuard {
    fn drop(&mut self) {
        let mut state = lock_state();
        let released = state.held.as_ref().is_some_and(|held| held.generation == self.generation);
        let old = if released {
            state.released = state.released.wrapping_add(1);
            MIC_FREED.notify_all();
            state.held.take()
        } else {
            None
        };
        drop(state);
        drop(old);
    }
}

impl std::fmt::Debug for MicGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicGuard").field("owner", &self.owner).finish()
    }
}

/// Acquire microphone ownership. The device must not be opened unless this
/// returns a guard; hold it for the whole capture lifetime.
///
/// The three exclusive owners fail immediately while another exclusive owner
/// holds the mic, except `Dictation`, which waits up to [`WAKE_RELEASE_TIMEOUT`]
/// for an ending `ManagerLive` call to drop its guard. Acquiring one of them
/// while `Wake` holds it first asks the wake holder to stop and waits the same
/// timeout for its guard to drop. `Wake` fails whenever any owner holds the mic.
pub fn acquire(owner: MicOwner) -> Result<MicGuard, String> {
    if owner == MicOwner::Wake { return acquire_wake(); }
    acquire_exclusive(owner)
}

fn acquire_wake() -> Result<MicGuard, String> {
    let mut state = lock_state();
    if let Some(held) = &state.held { return Err(in_use(held.owner)); }
    Ok(install(&mut state, MicOwner::Wake))
}

fn acquire_exclusive(owner: MicOwner) -> Result<MicGuard, String> {
    let stop = {
        let mut state = lock_state();
        match state.held.as_ref().map(|held| held.owner) {
            None => return Ok(install(&mut state, owner)),
            Some(MicOwner::Wake) => {
                let held = state.held.as_mut().expect("checked above");
                held.stop_requested = true;
                held.stop.take()
            }
            Some(MicOwner::ManagerLive) if owner == MicOwner::Dictation => None,
            Some(held_owner) => return Err(in_use(held_owner)),
        }
    };
    if let Some(stop) = stop { stop(); }
    let deadline = Instant::now() + WAKE_RELEASE_TIMEOUT;
    let mut state = lock_state();
    loop {
        match state.held.as_ref().map(|held| held.owner) {
            None => return Ok(install(&mut state, owner)),
            Some(held_owner @ (MicOwner::Wake | MicOwner::ManagerLive))
                if held_owner == MicOwner::Wake || owner == MicOwner::Dictation =>
            {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() { return Err(in_use(held_owner)); }
                let (guard, _) = MIC_FREED
                    .wait_timeout(state, remaining)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state = guard;
            }
            Some(held_owner) => return Err(in_use(held_owner)),
        }
    }
}

/// Current microphone owner, for status/errors. Never opens the device.
pub fn current_owner() -> Option<MicOwner> {
    lock_state().held.as_ref().map(|held| held.owner)
}

/// A notification token for a wake-word listener waiting to resume.
#[derive(Debug)]
pub struct FreeWatch {
    released: u64,
}

/// Create a watch for the microphone becoming free. A wake listener normally
/// creates it before (or just after) its acquire fails, then calls
/// [`FreeWatch::wait`] and retries [`acquire`] when notified.
pub fn watch_free() -> FreeWatch {
    let state = lock_state();
    FreeWatch { released: state.released }
}

impl FreeWatch {
    /// Wait up to `timeout` until the microphone is free. Returns true if it is
    /// free (so a wake acquire can be attempted). Returns false on timeout or
    /// if the holder released the mic and a new owner took it before this
    /// waiter ran; on false, the watch is re-armed for the new owner, so the
    /// caller should re-check and keep waiting.
    pub fn wait(&mut self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock_state();
        loop {
            if state.held.is_none() {
                self.released = state.released;
                return true;
            }
            if state.released != self.released {
                self.released = state.released;
                return false;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() { return false; }
            let (guard, _) = MIC_FREED
                .wait_timeout(state, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            state = guard;
        }
    }
}

#[cfg(test)]
pub(crate) fn test_guard() -> MutexGuard<'static, ()> {
    static TEST_LOCK: Mutex<()> = Mutex::new(());
    let guard = TEST_LOCK.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let mut state = lock_state();
    state.held = None;
    state.released = 0;
    MIC_FREED.notify_all();
    guard
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;

    fn test_lock() -> MutexGuard<'static, ()> { test_guard() }

    struct FakeWake {
        stop: Arc<AtomicBool>,
        released: Arc<AtomicBool>,
        guard: Arc<Mutex<Option<MicGuard>>>,
    }

    fn fake_wake() -> FakeWake {
        let guard = Arc::new(Mutex::new(Some(acquire(MicOwner::Wake).unwrap())));
        let stop = Arc::new(AtomicBool::new(false));
        let released = Arc::new(AtomicBool::new(false));
        let stop_cb = stop.clone();
        let released_cb = released.clone();
        let guard_cb = guard.clone();
        let registered = guard
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .set_stop_callback(move || {
                stop_cb.store(true, Ordering::SeqCst);
                let held = guard_cb.lock().unwrap().take();
                drop(held);
                released_cb.store(true, Ordering::SeqCst);
            });
        assert!(registered, "the wake guard accepts a stop callback");
        FakeWake { stop, released, guard }
    }

    #[test]
    fn dictation_recorder_and_manager_live_are_exclusive() {
        let _lock = test_lock();
        let owners = [MicOwner::Dictation, MicOwner::Recorder, MicOwner::ManagerLive];
        for first in owners {
            let guard = acquire(first).unwrap();
            assert_eq!(guard.owner(), first);
            assert_eq!(current_owner(), Some(first));
            for second in owners {
                if second == first { continue; }
                assert_eq!(acquire(second).unwrap_err(), format!("The microphone is already in use by {}.", first.label()));
            }
            drop(guard);
            assert_eq!(current_owner(), None);
            for second in owners {
                let guard = acquire(second).unwrap();
                assert_eq!(guard.owner(), second);
                drop(guard);
            }
        }
    }

    #[test]
    fn wake_is_refused_while_another_owner_holds_the_microphone() {
        let _lock = test_lock();
        for owner in [MicOwner::Dictation, MicOwner::Recorder, MicOwner::ManagerLive] {
            let guard = acquire(owner).unwrap();
            assert_eq!(acquire(MicOwner::Wake).unwrap_err(), format!("The microphone is already in use by {}.", owner.label()));
            drop(guard);
            let wake = acquire(MicOwner::Wake).unwrap();
            assert_eq!(wake.owner(), MicOwner::Wake);
            assert_eq!(acquire(MicOwner::Wake).unwrap_err(), "The microphone is already in use by the wake-word listener.");
            drop(wake);
        }
    }

    #[test]
    fn each_owner_preempts_wake() {
        let _lock = test_lock();
        for owner in [MicOwner::Dictation, MicOwner::Recorder, MicOwner::ManagerLive] {
            let wake = fake_wake();
            let guard = acquire(owner).unwrap();
            assert_eq!(guard.owner(), owner);
            assert!(wake.stop.load(Ordering::SeqCst), "{:?} must ask wake to stop", owner);
            assert!(wake.released.load(Ordering::SeqCst), "wake must release before {:?} acquires", owner);
            assert!(wake.guard.lock().unwrap().is_none());
            assert_eq!(current_owner(), Some(owner));
            drop(guard);
        }
    }

    #[test]
    fn preemption_waits_for_wake_to_release() {
        let _lock = test_lock();
        let wake = acquire(MicOwner::Wake).unwrap();
        let holder = Arc::new(Mutex::new(Some(wake)));
        let stop = Arc::new(AtomicBool::new(false));
        let stop_cb = stop.clone();
        let holder_cb = holder.clone();
        let worker: Arc<Mutex<Option<std::thread::JoinHandle<()>>>> = Arc::new(Mutex::new(None));
        let worker_cb = worker.clone();
        let registered = holder
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .set_stop_callback(move || {
                stop_cb.store(true, Ordering::SeqCst);
                let holder_thread = holder_cb.clone();
                let handle = std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(40));
                    let held = holder_thread.lock().unwrap().take();
                    drop(held);
                });
                *worker_cb.lock().unwrap() = Some(handle);
            });
        assert!(registered);
        let guard = acquire(MicOwner::Recorder).unwrap();
        assert!(stop.load(Ordering::SeqCst));
        assert_eq!(current_owner(), Some(MicOwner::Recorder));
        if let Some(handle) = worker.lock().unwrap().take() { handle.join().unwrap(); }
        drop(guard);
    }

    #[test]
    fn dictation_waits_for_an_ending_manager_live_call_to_release() {
        let _lock = test_lock();
        let guard = acquire(MicOwner::ManagerLive).unwrap();
        let holder = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(40));
            drop(guard);
        });
        let dict = acquire(MicOwner::Dictation).unwrap();
        assert_eq!(dict.owner(), MicOwner::Dictation);
        holder.join().unwrap();
        drop(dict);
    }

    #[test]
    fn preemption_is_bounded_when_wake_never_releases() {
        let _lock = test_lock();
        let wake = acquire(MicOwner::Wake).unwrap();
        assert!(wake.set_stop_callback(|| {}));
        let started = Instant::now();
        let err = acquire(MicOwner::Dictation).unwrap_err();
        assert!(started.elapsed() >= WAKE_RELEASE_TIMEOUT - Duration::from_millis(50));
        assert_eq!(err, "The microphone is already in use by the wake-word listener.");
        assert_eq!(current_owner(), Some(MicOwner::Wake));
        drop(wake);
        let guard = acquire(MicOwner::Dictation).unwrap();
        drop(guard);
    }

    #[test]
    fn a_watch_is_notified_when_the_microphone_is_released() {
        let _lock = test_lock();
        let guard = acquire(MicOwner::Dictation).unwrap();
        let mut watch = watch_free();
        assert!(!watch.wait(Duration::from_millis(20)), "held microphone does not report free");
        let (tx, rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            let free = watch.wait(Duration::from_secs(2));
            let _ = tx.send(free);
        });
        std::thread::sleep(Duration::from_millis(20));
        drop(guard);
        assert!(rx.recv_timeout(Duration::from_secs(2)).unwrap(), "release must notify the waiter");
        waiter.join().unwrap();
    }
}
