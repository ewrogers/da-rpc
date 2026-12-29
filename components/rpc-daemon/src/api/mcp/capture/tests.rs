use super::*;
use std::{io::Cursor, sync::mpsc};

#[test]
fn native_and_doubled_frames_crop_window_borders_and_round_trip_as_mcp_png() {
    for scale in [1, 2] {
        let crop = Crop {
            left: 5,
            top: 29,
            scale,
        };
        let pitch = (WIDTH * scale + 11) * 4 + 16;
        let mut source = vec![0xcc; pitch * (HEIGHT * scale + 34)];
        let mut expected = Vec::new();
        for y in 0..HEIGHT {
            for x in 0..WIDTH {
                let offset = (crop.top + y * scale) * pitch + (crop.left + x * scale) * 4;
                source[offset..offset + 4].copy_from_slice(&[y as u8, 33, x as u8, 0]);
                expected.extend_from_slice(&[x as u8, 33, y as u8]);
            }
        }
        let rgb = crop
            .rgb(|y| source.get(y * pitch..(y + 1) * pitch))
            .unwrap();
        let reply = serde_json::to_value(encode(42, &rgb).unwrap()).unwrap();
        assert_eq!(
            reply["structuredContent"],
            serde_json::json!({"pid":42, "width":640, "height":480})
        );
        let image = &reply["content"][0];
        assert_eq!(image["type"], "image");
        assert_eq!(image["mimeType"], "image/png");
        let bytes = STANDARD.decode(image["data"].as_str().unwrap()).unwrap();
        let mut reader = png::Decoder::new(Cursor::new(bytes)).read_info().unwrap();
        let mut decoded = vec![0; expected.len()];
        let info = reader.next_frame(&mut decoded).unwrap();
        assert_eq!((info.width, info.height), (640, 480));
        assert!(decoded == expected);
    }
}

#[test]
fn invalid_or_blank_frames_are_rejected() {
    let crop = Crop {
        top: 0,
        left: 0,
        scale: 1,
    };
    assert!(crop.rgb(|_| Some(&[0; WIDTH * 4 - 1])).is_err());
    assert!(
        crop.rgb(|y| (y < HEIGHT - 1).then_some(&[0; WIDTH * 4]))
            .is_err()
    );
    assert!(
        Crop {
            left: usize::MAX,
            ..crop
        }
        .rgb(|_| None)
        .is_err()
    );
    assert!(Crop { scale: 3, ..crop }.rgb(|_| None).is_err());
    assert!(encode(42, &[1, 2, 3]).is_err());
    assert!(encode(42, &vec![0; WIDTH * HEIGHT * 3]).is_err());
}

#[tokio::test]
async fn slow_workers_do_not_block_tokio_or_leak_capacity_on_timeout() {
    let captures = Captures::default();
    let (release, wait) = mpsc::channel();
    let error = captures
        .run(1, Duration::from_millis(20), move || {
            let _ = wait.recv_timeout(Duration::from_secs(5));
            Err("finished")
        })
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::GATEWAY_TIMEOUT);
    let busy = captures
        .clone()
        .run(1, DEADLINE, || panic!())
        .await
        .unwrap_err();
    assert_eq!(busy.status, StatusCode::TOO_MANY_REQUESTS);
    let (started, ready) = oneshot::channel();
    let (release_second, wait_second) = mpsc::channel();
    let other = captures.clone();
    let task = tokio::spawn(async move {
        other
            .run(2, DEADLINE, move || {
                started.send(()).unwrap();
                wait_second.recv_timeout(DEADLINE).unwrap();
                Ok(CallToolResult::default())
            })
            .await
    });
    ready.await.unwrap();
    let busy = captures.run(3, DEADLINE, || panic!()).await.unwrap_err();
    assert_eq!(busy.status, StatusCode::TOO_MANY_REQUESTS);
    release_second.send(()).unwrap();
    task.await.unwrap().unwrap();
    captures
        .run(2, DEADLINE, || Ok(CallToolResult::default()))
        .await
        .unwrap();
    release.send(()).unwrap();
}

/// Exercise the process-wide WinRT factory lifetime across separate workers.
/// Use a plain system control so this never needs a game client or private pixels.
#[cfg(windows)]
#[test]
#[ignore = "Requires an interactive Windows desktop and Windows Graphics Capture"]
fn consecutive_windows_frames_survive_worker_exit() {
    use windows::{
        Win32::{
            Graphics::Gdi::UpdateWindow,
            UI::{
                HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetThreadDpiAwarenessContext},
                WindowsAndMessaging::{
                    CreateWindowExW, DestroyWindow, WINDOW_STYLE, WS_EX_NOACTIVATE, WS_POPUP,
                    WS_VISIBLE,
                },
            },
        },
        core::w,
    };
    for scale in [1, 2, 1] {
        std::thread::spawn(move || {
            const SS_WHITERECT: WINDOW_STYLE = WINDOW_STYLE(6);
            // SAFETY: the worker owns the window and DPI context. STATIC is a
            // system class. All strings are static and there is no user data.
            let window = unsafe {
                SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let hwnd = CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    w!("STATIC"),
                    w!("daRPC capture test"),
                    WS_POPUP | WS_VISIBLE | SS_WHITERECT,
                    0,
                    0,
                    640 * scale,
                    480 * scale,
                    None,
                    None,
                    None,
                    None,
                )
                .unwrap();
                let _ = UpdateWindow(hwnd);
                hwnd
            };
            let frame = super::platform::capture(window);
            // SAFETY: the same thread created this window and finished capture.
            unsafe { DestroyWindow(window) }.unwrap();
            let rgb = frame.unwrap();
            assert_eq!(rgb.len(), WIDTH * HEIGHT * 3);
            assert_eq!(rgb[(HEIGHT / 2 * WIDTH + WIDTH / 2) * 3..][..3], [255; 3]);
        })
        .join()
        .unwrap();
    }
}
