//! One window, one frame. Never ask the client to paint or read the desktop.
use super::Crop;
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::{LazyLock, mpsc},
    time::Duration,
};
use windows::{
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{Direct3D11CaptureFramePool, GraphicsCaptureItem, GraphicsCaptureSession},
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
        SizeInt32,
    },
    Win32::{
        Foundation::{HMODULE, HWND, POINT, RECT},
        Graphics::{
            Direct3D::D3D_DRIVER_TYPE_HARDWARE,
            Direct3D11::*,
            Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute},
            Dxgi::{Common::DXGI_FORMAT_B8G8R8A8_UNORM, IDXGIDevice},
            Gdi::ClientToScreen,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
            WindowsAndMessaging::{GetClientRect, GetWindowRect, IsIconic, IsWindowVisible},
        },
    },
    core::{Interface, factory},
};
use windows_sys::Win32::{
    Foundation::FILETIME,
    System::Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
};

type Result<T> = std::result::Result<T, &'static str>;
const WINDOW: &str = "No unique visible game window for this client";
const GEOMETRY: &str = "Window resized or unsupported client dimensions";
const GRAPHICS: &str = "Windows Graphics Capture unavailable";
const READBACK: &str = "Cannot read captured surface";

pub(super) fn read(pid: u32, created: Option<u64>) -> Result<Vec<u8>> {
    // Keep the process object alive so its PID cannot be recycled during capture.
    let _process = process(pid, created)?;
    let window = game_window(pid)?;
    let result = capture(window);
    if game_window(pid)? != window {
        return Err(WINDOW);
    }
    result
}

fn process(pid: u32, created: Option<u64>) -> Result<OwnedHandle> {
    // SAFETY: only query rights are requested for the selected PID.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return Err("Cannot verify game process");
    }
    // SAFETY: OpenProcess returned a new non-null handle owned by this worker.
    let owned = unsafe { OwnedHandle::from_raw_handle(handle) };
    if let Some(expected) = created {
        let mut times = [FILETIME::default(); 4];
        // SAFETY: the process is pinned and all four time outputs are distinct.
        let ok = unsafe {
            GetProcessTimes(
                handle,
                &raw mut times[0],
                &raw mut times[1],
                &raw mut times[2],
                &raw mut times[3],
            )
        };
        let actual = u64::from(times[0].dwHighDateTime) << 32 | u64::from(times[0].dwLowDateTime);
        if ok == 0 || expected != actual {
            return Err("Game process changed");
        }
    }
    Ok(owned)
}

fn game_window(pid: u32) -> Result<HWND> {
    let windows = crate::discovery::client_windows().map_err(|_| WINDOW)?;
    let mut matches = windows.into_iter().filter(|(owner, _)| *owner == pid);
    let (_, window) = matches.next().ok_or(WINDOW)?;
    if matches.next().is_some() {
        return Err(WINDOW);
    }
    Ok(HWND(window))
}

fn crop(window: HWND, size: SizeInt32) -> Result<Crop> {
    let mut client = RECT::default();
    let mut origin = POINT::default();
    let mut bounds = RECT::default();
    // SAFETY: all outputs are writable local structures. Windows validates the HWND.
    unsafe {
        if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
            return Err(WINDOW);
        }
        GetClientRect(window, &mut client).map_err(|_| WINDOW)?;
        ClientToScreen(window, &mut origin)
            .ok()
            .map_err(|_| WINDOW)?;
        DwmGetWindowAttribute(
            window,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut bounds).cast(),
            size_of::<RECT>() as u32,
        )
        .map_err(|_| GEOMETRY)?;
    }
    let scale = match (client.right, client.bottom) {
        (640, 480) => 1,
        (1280, 960) => 2,
        _ => return Err(GEOMETRY),
    };
    // Some Windows versions include invisible resize borders in the surface.
    let fits = |r: RECT| {
        r.right.checked_sub(r.left) == Some(size.Width)
            && r.bottom.checked_sub(r.top) == Some(size.Height)
    };
    if !fits(bounds) {
        // SAFETY: bounds is writable and only used on success.
        unsafe { GetWindowRect(window, &mut bounds) }.map_err(|_| WINDOW)?;
    }
    if !fits(bounds)
        || origin.x < bounds.left
        || origin.y < bounds.top
        || origin
            .x
            .checked_add(client.right)
            .is_none_or(|x| x > bounds.right)
        || origin
            .y
            .checked_add(client.bottom)
            .is_none_or(|y| y > bounds.bottom)
    {
        return Err(GEOMETRY);
    }
    Ok(Crop {
        left: origin.x.abs_diff(bounds.left) as usize,
        top: origin.y.abs_diff(bounds.top) as usize,
        scale,
    })
}

pub(super) fn capture(window: HWND) -> Result<Vec<u8>> {
    // WinRT caches agile activation factories across requests. Tearing down
    // the last apartment between frames can unload GraphicsCapture.dll
    // while those factories are still cached. One MTA lives with the daemon.
    static MTA: LazyLock<Result<()>> =
        LazyLock::new(|| windows::core::init_mta().map_err(|_| GRAPHICS));
    (*MTA)?;

    // SAFETY: only this dedicated worker's DPI context changes, until thread exit.
    if unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) }
        .0
        .is_null()
        || !GraphicsCaptureSession::IsSupported().unwrap_or(false)
    {
        return Err(GRAPHICS);
    }
    let interop =
        factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(|_| GRAPHICS)?;
    // SAFETY: target a single enumerated HWND. No monitor or desktop fallback.
    let item: GraphicsCaptureItem =
        unsafe { interop.CreateForWindow(window) }.map_err(|_| WINDOW)?;
    let size = item.Size().map_err(|_| WINDOW)?;
    if !(640..=1536).contains(&size.Width) || !(480..=1280).contains(&size.Height) {
        return Err(GEOMETRY);
    }
    let area = crop(window, size)?;
    let device = device().map_err(|_| GRAPHICS)?;
    let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(
        &device,
        DirectXPixelFormat::B8G8R8A8UIntNormalized,
        1,
        size,
    )
    .map_err(|_| GRAPHICS)?;
    let session = pool.CreateCaptureSession(&item).map_err(|_| GRAPHICS)?;
    let result = (|| {
        // Leave the game's software cursor intact and omit the host pointer.
        session
            .SetIsCursorCaptureEnabled(false)
            .map_err(|_| GRAPHICS)?;
        let (notify, ready) = mpsc::sync_channel(1);
        let token = pool
            .FrameArrived(&TypedEventHandler::new(move |_, _| {
                let _ = notify.try_send(());
                Ok(())
            }))
            .map_err(|_| GRAPHICS)?;
        session.StartCapture().map_err(|_| GRAPHICS)?;
        let arrived = ready.recv_timeout(Duration::from_secs(2));
        let _ = pool.RemoveFrameArrived(token);
        arrived.map_err(|_| "No window frame available")?;
        let frame = pool.TryGetNextFrame().map_err(|_| READBACK)?;
        if frame.ContentSize().map_err(|_| READBACK)? != size || crop(window, size)? != area {
            return Err(GEOMETRY);
        }
        let access: IDirect3DDxgiInterfaceAccess = frame
            .Surface()
            .and_then(|s| s.cast())
            .map_err(|_| READBACK)?;
        // SAFETY: the frame keeps this BGRA surface alive throughout readback.
        let texture: ID3D11Texture2D = unsafe { access.GetInterface() }.map_err(|_| READBACK)?;
        pixels(&texture, size, area)
    })();
    let _ = session.Close();
    let _ = pool.Close();
    result
}

fn device() -> windows::core::Result<IDirect3DDevice> {
    let mut device = None;
    // SAFETY: use the default hardware adapter and write one owned device interface.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )?
    };
    let dxgi: IDXGIDevice = device.ok_or_else(windows::core::Error::empty)?.cast()?;
    // SAFETY: DXGI interface belongs to the live D3D11 device above.
    unsafe { CreateDirect3D11DeviceFromDXGIDevice(&dxgi) }?.cast()
}

fn pixels(texture: &ID3D11Texture2D, size: SizeInt32, area: Crop) -> Result<Vec<u8>> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: texture is owned by the live frame and desc is writable.
    let device = unsafe {
        texture.GetDesc(&mut desc);
        texture.GetDevice()
    }
    .map_err(|_| READBACK)?;
    if desc.Width != size.Width as u32
        || desc.Height != size.Height as u32
        || desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM
        || desc.SampleDesc.Count != 1
        || desc.MipLevels != 1
        || desc.ArraySize != 1
    {
        return Err(READBACK);
    }
    desc.Usage = D3D11_USAGE_STAGING;
    desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
    desc.BindFlags = 0;
    desc.MiscFlags = 0;
    let mut staging = None;
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: the staging resource has identical dimensions, format and device.
    // Only the worker uses this immediate context. Map waits here, outside the game.
    let (context, staging) = unsafe {
        device
            .CreateTexture2D(&desc, None, Some(&mut staging))
            .map_err(|_| READBACK)?;
        let staging = staging.ok_or(READBACK)?;
        let context = device.GetImmediateContext().map_err(|_| READBACK)?;
        context.CopyResource(&staging, texture);
        context
            .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
            .map_err(|_| READBACK)?;
        (context, staging)
    };
    let pitch = mapped.RowPitch as usize;
    let result = if !mapped.pData.is_null() && (desc.Width as usize * 4..=16384).contains(&pitch) {
        area.rgb(|y| {
            if y >= desc.Height as usize {
                return None;
            }
            // SAFETY: each mapped BGRA row covers at least Width * 4 bytes.
            // Skip uninitialized padding and borrow only until the matching Unmap.
            Some(unsafe {
                std::slice::from_raw_parts(
                    mapped.pData.cast::<u8>().add(y * pitch),
                    desc.Width as usize * 4,
                )
            })
        })
    } else {
        Err(READBACK)
    };
    // SAFETY: matching successful Map. No borrowed pixels leave this function.
    unsafe { context.Unmap(&staging, 0) };
    result
}
