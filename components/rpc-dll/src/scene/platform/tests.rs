use super::*;
use std::time::Instant;
use windows::Win32::{
    Foundation::HWND,
    Graphics::DirectDraw::{
        DDLOCK_WRITEONLY, DDSCL_NORMAL, DDSD_CAPS, DDSD_HEIGHT, DDSD_WIDTH, DirectDrawCreate,
    },
};

#[test]
fn rejects_invalid_lock_descriptors_and_skips_padding() {
    let pitch = ROW_BYTES * 2;
    let mut storage = vec![0x55u8; pitch * HEIGHT];
    for row in storage.chunks_exact_mut(pitch) {
        row[ROW_BYTES..].fill(0x99);
    }
    let mut output = darpc_protocol::scene::buffer();
    let mut desc = DDSURFACEDESC {
        dwWidth: WIDTH as u32,
        dwHeight: HEIGHT as u32,
        lpSurface: storage.as_mut_ptr().cast(),
        ..Default::default()
    };
    desc.ddsCaps.dwCaps = CAPS;
    desc.ddpfPixelFormat.dwFlags = DDPF_RGB as u32;
    desc.ddpfPixelFormat.Anonymous1.dwRGBBitCount = 32;
    for invalid in [0, -1, ROW_BYTES as i32 - 1, i32::MAX] {
        desc.Anonymous1.lPitch = invalid;
        // SAFETY: the backing allocation is live and these pitches must be rejected before access.
        assert!(!unsafe { copy_locked(&desc, &mut output) });
    }
    desc.Anonymous1.lPitch = pitch as i32;
    // SAFETY: test storage supplies HEIGHT rows at the declared pitch.
    assert!(unsafe { copy_locked(&desc, &mut output) });
    assert!(output.iter().all(|&byte| byte == 0x55));
    desc.ddsCaps.dwCaps = 0;
    // SAFETY: the same allocation is still live.
    assert!(!unsafe { copy_locked(&desc, &mut output) });
}

#[test]
#[ignore = "requires an interactive Windows desktop with DirectDraw"]
fn native_scene_readback() {
    // SAFETY: test-local v1 COM objects, valid descriptors, no aggregation,
    // normal windowed mode, and one full lock around initialization.
    let (_draw, surface) = unsafe {
        let mut draw = None;
        DirectDrawCreate(ptr::null_mut(), &raw mut draw, None).unwrap();
        let draw = draw.unwrap();
        draw.SetCooperativeLevel(HWND::default(), DDSCL_NORMAL as u32)
            .unwrap();
        let mut desc = DDSURFACEDESC {
            dwSize: mem::size_of::<DDSURFACEDESC>() as u32,
            dwFlags: (DDSD_WIDTH | DDSD_HEIGHT | DDSD_CAPS) as u32,
            dwWidth: WIDTH as u32,
            dwHeight: HEIGHT as u32,
            ..Default::default()
        };
        desc.ddsCaps.dwCaps = CAPS;
        let mut surface = None;
        draw.CreateSurface(&raw mut desc, &raw mut surface, None)
            .unwrap();
        let surface = surface.unwrap();
        surface
            .Lock(
                ptr::null_mut(),
                &raw mut desc,
                DDLOCK_WRITEONLY as u32,
                HANDLE::default(),
            )
            .unwrap();
        let pitch = desc.Anonymous1.lPitch;
        assert!(pitch >= ROW_BYTES as i32);
        for y in 0..HEIGHT {
            let row = desc.lpSurface.cast::<u8>().add(y * pitch as usize);
            ptr::write_bytes(row, y as u8, ROW_BYTES);
        }
        surface.Unlock(desc.lpSurface).unwrap();
        (draw, surface)
    };
    // Exercise the ownership boundary with a real v1 interface and a
    // synthetic controller, without a running game or a client hook.
    check_worker_transfer(&surface);
    let mut buffer = darpc_protocol::scene::buffer();
    let mut micros = [0; 200];
    let mut comparison = [0; 200];
    let mut reference = darpc_protocol::scene::buffer();
    for (sample, plain) in micros.iter_mut().zip(&mut comparison) {
        let start = Instant::now();
        assert!(copy_surface(&surface, &mut buffer));
        *sample = start.elapsed().as_micros();
        let start = Instant::now();
        reference.copy_from_slice(&buffer[..]);
        std::hint::black_box(&reference);
        *plain = start.elapsed().as_micros();
    }
    comparison.sort_unstable();
    eprintln!(
        "contiguous memcpy (us) p50={} p95={} max={}",
        comparison[99], comparison[189], comparison[199]
    );
    for (y, row) in buffer.as_chunks::<ROW_BYTES>().0.iter().enumerate() {
        assert!(row.iter().all(|&v| v == y as u8));
    }
    micros.sort_unstable();
    eprintln!(
        "scene lock + copy + unlock (us) p50={} p95={} max={}",
        micros[99], micros[189], micros[199]
    );
}

fn check_worker_transfer(surface: &IDirectDrawSurface) {
    use crate::scene::Slot;
    use darpc_win32::pipe::{PipeClient, PipeServer, StopEvent, scene};
    use std::{thread, time::Duration};

    static REQUEST: Slot = Slot::new();
    let pid = std::process::id();
    let control = PipeServer::bind(pid, StopEvent::new().unwrap()).unwrap();
    let _controller = PipeClient::connect(pid).unwrap();
    control.accept().unwrap();
    let _server = scene::Server::start(&control, [23; 16], || {
        REQUEST.request(Duration::from_secs(1))
    })
    .unwrap();
    let reader = thread::spawn(move || scene::capture(pid, [23; 16]));
    let start = Instant::now();
    while !reader.is_finished() && start.elapsed() < Duration::from_secs(2) {
        REQUEST.observe(|dst| {
            // SAFETY: this test owns the v1 interface on the calling thread.
            unsafe { copy_borrowed(surface.as_raw(), dst)? };
            Some(Format::Rgb565)
        });
        thread::sleep(Duration::from_millis(1));
    }
    let frame = reader.join().unwrap().unwrap().unwrap();
    assert_eq!(frame.format, Format::Rgb565);
    for (y, row) in frame.pixels.as_chunks::<ROW_BYTES>().0.iter().enumerate() {
        assert!(row.iter().all(|&byte| byte == y as u8));
    }
}
