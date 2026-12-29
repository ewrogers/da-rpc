//! Injected daRPC client component.

#[cfg(all(windows, not(test)))]
mod actions;
#[cfg(any(windows, test))]
mod atomic_sequence;
#[cfg(any(windows, test))]
mod bulletin;
#[cfg(any(windows, test))]
mod client_text;
#[cfg(any(windows, test))]
mod collections;
#[cfg(any(windows, test))]
mod commands;
#[cfg(any(windows, test))]
mod diagnostics;
#[cfg(any(windows, test))]
mod dialog;
#[cfg(any(windows, test))]
mod event_queue;
#[cfg(any(windows, test))]
mod exchange;
#[cfg(any(windows, test))]
mod field_map;
#[cfg(any(windows, test))]
mod group;
#[cfg(any(windows, test))]
mod heartbeat_priority;
#[cfg(windows)]
mod hooks;
#[cfg(windows)]
mod identity;
#[cfg(any(windows, test))]
mod inline_bytes;
#[cfg(windows)]
mod ipc;
#[cfg(any(windows, test))]
mod legend;
#[cfg(windows)]
mod lifecycle;
#[cfg(any(windows, test))]
mod log_file;
#[cfg(any(windows, test))]
mod look;
#[cfg(windows)]
mod map_name;
#[cfg(any(windows, test))]
mod message_dialog;
#[cfg(any(windows, test))]
mod movement_transition;
#[cfg(any(windows, test))]
mod objects;
#[cfg(any(windows, test))]
mod packet;
#[cfg(any(windows, test))]
#[cfg(any(windows, test))]
#[cfg(any(windows, test))]
mod player;
#[cfg(windows)]
mod process_memory;
#[cfg(any(windows, test))]
mod route;
#[cfg(any(windows, test))]
mod scene;
#[cfg(any(windows, test))]
mod server_event;
#[cfg(any(windows, test))]
#[cfg(windows)]
mod snapshot;
#[cfg(any(windows, test))]
mod state;
#[cfg(any(windows, test))]
mod transfer_slot;
#[cfg(windows)]
mod who;
#[cfg(any(windows, test))]
mod wrapping_time;

#[cfg(windows)]
use windows_sys::{
    Win32::Foundation::{HINSTANCE, TRUE},
    core::BOOL,
};

#[cfg(windows)]
use darpc_win32::lifecycle::{InitializeFn, InitializeOptions, ShutdownFn, Status};

#[cfg(windows)]
#[unsafe(no_mangle)]
/// Minimal Windows DLL entry point.
///
/// # Safety
///
/// Windows must call this function using the documented DLL entry-point ABI
/// and provide the loader-supplied argument values.
pub unsafe extern "system" fn DllMain(
    _module: HINSTANCE,
    _reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> BOOL {
    TRUE
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "system" fn darpc_initialize(options: u32) -> Status {
    std::panic::catch_unwind(|| {
        let Some(options) = InitializeOptions::decode(options) else {
            return Status::UNSUPPORTED_ABI_VERSION;
        };

        diagnostics::initialize(options.hook_timing());

        if let Err(error) = lifecycle::initialize() {
            diagnostics::disable();
            return if error.unload_is_safe() {
                Status::INTERNAL_ERROR
            } else {
                Status::UNLOAD_UNSAFE
            };
        }

        Status::OK
    })
    .unwrap_or(Status::INTERNAL_ERROR)
}

#[cfg(windows)]
#[unsafe(no_mangle)]
pub extern "system" fn darpc_shutdown(reserved: u32) -> Status {
    std::panic::catch_unwind(|| {
        if reserved != 0 {
            return Status::INVALID_ARGUMENT;
        }

        if lifecycle::shutdown().is_err() {
            return Status::INTERNAL_ERROR;
        }

        diagnostics::disable();

        Status::OK
    })
    .unwrap_or(Status::INTERNAL_ERROR)
}

#[cfg(windows)]
const _: InitializeFn = darpc_initialize;

#[cfg(windows)]
const _: ShutdownFn = darpc_shutdown;
