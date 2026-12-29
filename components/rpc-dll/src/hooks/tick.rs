use darpc_game_client::{EVENT_DISPATCHER_TICK_ENTRY, EVENT_DISPATCHER_TICK_RVA};
use darpc_hook::{DetourActivity, InstallError, InstalledDetour};
use darpc_protocol::HookTimingStage;
use std::{
    io, panic,
    sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering},
    time::Duration,
};

use super::support;
use crate::{commands, diagnostics, snapshot};

pub(crate) const NAME: &str = "event_dispatcher_tick";

const DETOUR_RANGE_LEN: usize = 64;
const INSTALL_TIMEOUT: Duration = Duration::from_secs(5);
const UNINSTALL_TIMEOUT: Duration = Duration::from_secs(5);
const COMMIT_RETRY_INTERVAL: Duration = Duration::from_millis(1);

#[unsafe(no_mangle)]
static TICK_HOOK_ACTIVITY: DetourActivity = DetourActivity::new();
static TICK_TRAMPOLINE: AtomicUsize = AtomicUsize::new(0);
static TICK_COUNT: AtomicU32 = AtomicU32::new(0);
static TICK_HOOK_INSTALLED: AtomicBool = AtomicBool::new(false);
static TICK_RELOCATED_BYTES: AtomicU32 = AtomicU32::new(0);
static WORK_CADENCE: WorkCadence = WorkCadence::new();

// The detour calls this only on the client main thread. Atomics make the static
// state safe to share with installation, which resets it before the hook runs.
struct WorkCadence {
    initialized: AtomicBool,
    last_tick_ms: AtomicU32,
}

impl WorkCadence {
    const fn new() -> Self {
        Self {
            initialized: AtomicBool::new(false),
            last_tick_ms: AtomicU32::new(0),
        }
    }

    fn reset(&self) {
        self.initialized.store(false, Ordering::Relaxed);
    }

    fn begin(&self, tick_ms: u32) -> bool {
        if self.initialized.load(Ordering::Relaxed)
            && self.last_tick_ms.load(Ordering::Relaxed) == tick_ms
        {
            return false;
        }
        self.last_tick_ms.store(tick_ms, Ordering::Relaxed);
        self.initialized.store(true, Ordering::Relaxed);
        true
    }
}

pub(crate) struct TickHook {
    detour: InstalledDetour,
    relocated_bytes: u8,
    install_warning: Option<io::Error>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TickHealth {
    pub(crate) installed: bool,
    pub(crate) relocated_bytes: u8,
    pub(crate) tick_count: u32,
}

impl TickHook {
    pub(crate) fn install() -> Result<Self, InstallError> {
        let target = support::target_address(
            support::module_base()?,
            EVENT_DISPATCHER_TICK_RVA,
            "tick target",
        )?;
        support::validate_bytes(target, &EVENT_DISPATCHER_TICK_ENTRY, "tick entry")?;

        // SAFETY: the supported executable fingerprint and exact target entry
        // bytes were validated. The detour preserves the target's thiscall ABI,
        // stays loaded with this DLL, and brackets its full execution with the
        // supplied activity counter.
        let mut prepared = unsafe {
            support::prepare_detour(
                target,
                event_dispatcher_tick_detour as *mut u8,
                DETOUR_RANGE_LEN,
                &TICK_HOOK_ACTIVITY,
                "tick detour",
            )
        }?;
        let relocated_bytes = support::relocated_bytes(&prepared, "tick prologue")?;

        commands::reset();
        snapshot::reset();
        WORK_CADENCE.reset();
        TICK_COUNT.store(0, Ordering::Release);
        TICK_RELOCATED_BYTES.store(u32::from(relocated_bytes), Ordering::Release);
        TICK_TRAMPOLINE.store(
            prepared.trampoline_address().map_err(InstallError::from)?,
            Ordering::Release,
        );

        let mut detour = match support::install_prepared(
            &mut prepared,
            INSTALL_TIMEOUT,
            COMMIT_RETRY_INTERVAL,
        ) {
            Ok(detour) => detour,
            Err(error) => {
                TICK_TRAMPOLINE.store(0, Ordering::Release);
                TICK_RELOCATED_BYTES.store(0, Ordering::Release);
                return Err(InstallError::from(error));
            }
        };
        let install_warning = detour.take_resume_warning().map(support::detour_error);
        TICK_HOOK_INSTALLED.store(true, Ordering::Release);

        Ok(Self {
            detour,
            relocated_bytes,
            install_warning,
        })
    }

    pub(crate) const fn relocated_bytes(&self) -> u8 {
        self.relocated_bytes
    }

    pub(crate) fn take_install_warning(&mut self) -> Option<io::Error> {
        self.install_warning.take()
    }

    pub(crate) fn uninstall(&mut self) -> io::Result<bool> {
        let changed =
            support::uninstall_detour(&mut self.detour, UNINSTALL_TIMEOUT, COMMIT_RETRY_INTERVAL)
                .map_err(support::detour_error)?;
        TICK_HOOK_INSTALLED.store(false, Ordering::Release);
        TICK_TRAMPOLINE.store(0, Ordering::Release);
        TICK_RELOCATED_BYTES.store(0, Ordering::Release);
        Ok(changed)
    }
}

pub(crate) fn health() -> TickHealth {
    TickHealth {
        installed: TICK_HOOK_INSTALLED.load(Ordering::Acquire),
        relocated_bytes: TICK_RELOCATED_BYTES.load(Ordering::Acquire) as u8,
        tick_count: TICK_COUNT.load(Ordering::Acquire),
    }
}

#[unsafe(naked)]
unsafe extern "thiscall" fn event_dispatcher_tick_detour(_dispatcher: *mut core::ffi::c_void) {
    // The original dispatcher can remain active for the client lifetime. End
    // DLL activity before tail-jumping so uninstall only waits for observe_tick.
    core::arch::naked_asm!(
        "lock inc dword ptr [{activity}]",
        "push ecx",
        "call {observe}",
        "pop ecx",
        "lock dec dword ptr [{activity}]",
        "jmp dword ptr [{trampoline}]",
        activity = sym TICK_HOOK_ACTIVITY,
        observe = sym observe_tick,
        trampoline = sym TICK_TRAMPOLINE,
    );
}

extern "C" fn observe_tick() {
    let _ = panic::catch_unwind(|| {
        TICK_COUNT.fetch_add(1, Ordering::Relaxed);
        let tick_ms = darpc_win32::pipe::sender_tick_ms();
        if !WORK_CADENCE.begin(tick_ms) {
            return;
        }
        if diagnostics::hook_timing_enabled() {
            diagnostics::measure(HookTimingStage::Tick, || observe_tick_timed(tick_ms));
        } else {
            observe_tick_untimed(tick_ms);
        }
    });
}

#[inline]
fn observe_tick_untimed(tick_ms: u32) {
    commands::observe_tick();
    crate::player::observe_tick(tick_ms);
    crate::state::observe_tick(tick_ms);
    snapshot::observe_tick();
    crate::scene::observe_tick();
}

#[inline]
fn observe_tick_timed(tick_ms: u32) {
    diagnostics::measure(HookTimingStage::Commands, commands::observe_tick);
    diagnostics::measure(HookTimingStage::Player, || {
        crate::player::observe_tick(tick_ms);
    });
    diagnostics::measure(HookTimingStage::State, || {
        crate::state::observe_tick(tick_ms);
    });
    diagnostics::measure(HookTimingStage::Snapshot, snapshot::observe_tick);
    crate::scene::observe_tick();
}

#[cfg(test)]
mod tests {
    use super::{WorkCadence, support};
    use darpc_game_client::EVENT_DISPATCHER_TICK_ENTRY;
    use std::ptr::NonNull;

    #[test]
    fn validates_the_exact_tick_entry() {
        let mut entry = EVENT_DISPATCHER_TICK_ENTRY;
        let target = NonNull::new(entry.as_mut_ptr()).unwrap();
        support::validate_bytes(target, &EVENT_DISPATCHER_TICK_ENTRY, "tick entry").unwrap();

        let mut wrong_entry = EVENT_DISPATCHER_TICK_ENTRY;
        wrong_entry[0] ^= 0xFF;
        let wrong_target = NonNull::new(wrong_entry.as_mut_ptr()).unwrap();
        let error =
            support::validate_bytes(wrong_target, &EVENT_DISPATCHER_TICK_ENTRY, "tick entry")
                .unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
        assert!(error.to_string().contains("bytes do not match"));
    }

    #[test]
    fn coalesces_work_within_one_windows_tick() {
        let cadence = WorkCadence::new();

        assert!(cadence.begin(42));
        assert!(!cadence.begin(42));
        assert!(cadence.begin(43));
        assert!(!cadence.begin(43));
    }

    #[test]
    fn accepts_wrapping_and_reset_windows_ticks() {
        let cadence = WorkCadence::new();

        assert!(cadence.begin(u32::MAX));
        assert!(cadence.begin(0));
        assert!(!cadence.begin(0));

        cadence.reset();
        assert!(cadence.begin(0));
    }
}
