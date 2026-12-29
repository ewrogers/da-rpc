//! A single nonwaiting lock on the idle 7.41 system-memory scene.
use crate::process_memory::{ProcessMemory, read, read_pointer32};
use darpc_protocol::scene::{BYTE_LEN, Format, HEIGHT, ROW_BYTES, WIDTH};
use std::{ffi::c_void, mem, ptr};
use windows::{
    Win32::{
        Foundation::HANDLE,
        Graphics::DirectDraw::{
            DDLOCK_DONOTWAIT, DDLOCK_NOSYSLOCK, DDLOCK_READONLY, DDPF_RGB, DDSCAPS_OFFSCREENPLAIN,
            DDSCAPS_SYSTEMMEMORY, DDSURFACEDESC, IDirectDrawSurface, IDirectDrawSurface_Vtbl,
        },
    },
    core::Interface,
};
use windows_sys::Win32::System::{LibraryLoader::GetModuleHandleW, Threading::GetCurrentThreadId};

const CAPS: u32 = (DDSCAPS_OFFSCREENPLAIN | DDSCAPS_SYSTEMMEMORY) as u32;
const FLAGS: u32 = (DDLOCK_READONLY | DDLOCK_DONOTWAIT | DDLOCK_NOSYSLOCK) as u32;

pub(super) fn copy(output: &mut [u8; BYTE_LEN]) -> Option<Format> {
    // SAFETY: a null name selects the executable. The thread lookup has no preconditions.
    let (base, thread) = unsafe { (GetModuleHandleW(ptr::null()) as usize, GetCurrentThreadId()) };
    let source = darpc_game_client::scene::surface(&ProcessMemory, base, thread)?;
    let format = match source.red_mask {
        0x7c00 => Format::Rgb555,
        0xf800 => Format::Rgb565,
        _ => return None,
    };
    let raw = source.address as *mut c_void;
    // SAFETY: the fingerprint-gated 7.41 main-thread tick owns the initialized,
    // idle canvas for this call. Its +0xc0 field holds the original v1 interface
    // installed by render_canvas_attach_surface. Neither it nor a lock escapes.
    unsafe { copy_borrowed(raw, output)? };
    Some(format)
}

/// # Safety
/// The caller must keep the original 32-bit IDirectDrawSurface alive on its
/// owning thread throughout the call.
unsafe fn copy_borrowed(raw: *mut c_void, output: &mut [u8; BYTE_LEN]) -> Option<()> {
    let vtable = read_pointer32(raw as usize)?;
    // Validate the whole v1 table before borrowing it, including both methods
    // needed to finish a lock. No client-owned reference crosses this boundary.
    if !vtable.is_multiple_of(mem::align_of::<IDirectDrawSurface_Vtbl>()) {
        return None;
    }
    let table = read::<[u8; mem::size_of::<IDirectDrawSurface_Vtbl>()]>(vtable)?;
    for offset in [
        mem::offset_of!(IDirectDrawSurface_Vtbl, Lock),
        mem::offset_of!(IDirectDrawSurface_Vtbl, Unlock),
    ] {
        let target = u32::from_le_bytes(table.get(offset..offset + 4)?.try_into().ok()?);
        read::<u8>(target as usize)?;
    }
    // SAFETY: the caller owns the v1 surface for this synchronous read.
    let surface = unsafe { IDirectDrawSurface::from_raw_borrowed(&raw)? };
    copy_surface(surface, output).then_some(())
}

fn copy_surface(surface: &IDirectDrawSurface, output: &mut [u8; BYTE_LEN]) -> bool {
    let mut desc = DDSURFACEDESC {
        dwSize: mem::size_of::<DDSURFACEDESC>() as u32,
        ..Default::default()
    };
    // Check HRESULTs directly. Even a busy surface must not construct a COM
    // error object on the game thread. Do not use the client's DDLOCK_WAIT.
    let vtable = surface.vtable();
    let raw = surface.as_raw();
    // SAFETY: a null rectangle requests the whole live surface. The initialized
    // v1 descriptor remains valid through Unlock. No event or async operation.
    let result = unsafe {
        (vtable.Lock)(
            raw,
            ptr::null_mut(),
            &raw mut desc,
            FLAGS,
            HANDLE::default(),
        )
    };
    if result.is_err() {
        return false;
    }
    // SAFETY: only a successful Lock reaches this call and we still own the lock.
    let copied = unsafe { copy_locked(&desc, output) };
    // SAFETY: every successful v1 lock is paired once, even for rejected layouts.
    let unlocked = unsafe { (vtable.Unlock)(raw, desc.lpSurface) };
    copied && unlocked.is_ok()
}

/// # Safety
/// The descriptor must belong to a live, successfully locked DirectDraw surface
/// distinct from the worker's output buffer. Do not allocate or panic here.
unsafe fn copy_locked(desc: &DDSURFACEDESC, output: &mut [u8; BYTE_LEN]) -> bool {
    if desc.lpSurface.is_null()
        || desc.ddsCaps.dwCaps & CAPS != CAPS
        || desc.dwWidth != WIDTH as u32
        || desc.dwHeight != HEIGHT as u32
        || desc.ddpfPixelFormat.dwFlags & DDPF_RGB as u32 == 0
    {
        return false;
    }
    // SAFETY: Lock supplies the row pitch and DDPF_RGB selects dwRGBBitCount.
    let (pitch, bits) = unsafe {
        (
            desc.Anonymous1.lPitch,
            desc.ddpfPixelFormat.Anonymous1.dwRGBBitCount,
        )
    };
    // The game uses the surface as storage for packed 16-bit scene rows even
    // when the desktop's surfaces are wider. Conversion happens at presentation.
    if !matches!(bits, 16 | 32) || !(ROW_BYTES as i32..=16384).contains(&pitch) {
        return false;
    }
    let source = desc.lpSurface.cast::<u8>();
    if pitch == ROW_BYTES as i32 {
        // SAFETY: the locked surface contains HEIGHT contiguous rows of ROW_BYTES.
        unsafe { ptr::copy_nonoverlapping(source, output.as_mut_ptr(), BYTE_LEN) };
    } else {
        for (y, row) in output.as_chunks_mut::<ROW_BYTES>().0.iter_mut().enumerate() {
            // SAFETY: positive pitch, height and row size were checked above.
            // Skip padding rather than sending bytes outside the logical scene.
            unsafe {
                ptr::copy_nonoverlapping(
                    source.add(y * pitch as usize),
                    row.as_mut_ptr(),
                    ROW_BYTES,
                )
            };
        }
    }
    true
}

#[cfg(test)]
mod tests;
