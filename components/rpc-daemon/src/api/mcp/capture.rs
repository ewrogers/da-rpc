//! On-demand window and scene capture. Only owned pixel data crosses the graphics boundary.
#[cfg(windows)]
mod platform;
#[cfg(test)]
mod tests;

use super::{ApiError, ApiState};
use crate::{api::resolve_client, registry::ClientSnapshotStatus};
use axum::http::StatusCode;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use darpc_protocol::scene::{HEIGHT, WIDTH};
use rmcp::model::{CallToolResult, ContentBlock};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::sync::oneshot;

const DEADLINE: Duration = Duration::from_secs(3);

#[derive(Clone, Default)]
pub(super) struct Captures {
    active: Arc<Mutex<BTreeSet<u32>>>,
}

// A timed-out or cancelled request retains its slot until the worker really exits.
struct Slot {
    captures: Captures,
    pid: u32,
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.captures
            .active
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .remove(&self.pid);
    }
}

impl Captures {
    pub(super) async fn capture(
        &self,
        state: &ApiState,
        selector: &str,
        include_cursor: bool,
    ) -> Result<CallToolResult, ApiError> {
        let (pid, identity) = {
            let registry = state.snapshot();
            let client = resolve_client(&registry, selector)?;
            if !include_cursor
                && (client.status != ClientSnapshotStatus::Connected || client.identity.is_none())
            {
                return Err(ApiError::new(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "capture_requires_dll",
                    "Cursor-free capture requires a connected daRPC DLL with scene support",
                    Some(client.pid),
                ));
            }
            (client.pid, client.identity)
        };
        let frame = self
            .run(pid, DEADLINE, move || {
                #[cfg(windows)]
                {
                    let rgb = if include_cursor {
                        platform::read(pid, identity.map(|id| id.process_creation_time))?
                    } else {
                        let id = identity.ok_or("Missing client identity")?;
                        darpc_win32::pipe::scene::capture(pid, id.dll_instance_id)
                            .map_err(|_| "Scene capture unavailable. Check the DLL version and client activity")?
                            .ok_or("No independent, readable scene was available on the client tick")?
                            .into_rgb()
                    };
                    encode(pid, &rgb)
                }
                #[cfg(not(windows))]
                Err("Window capture requires Windows")
            })
            .await?;
        let current = state.snapshot();
        let client = resolve_client(&current, selector)?;
        if (client.pid, client.identity) != (pid, identity)
            || (!include_cursor && client.status != ClientSnapshotStatus::Connected)
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "client_changed",
                "Client changed during capture",
                Some(pid),
            ));
        }
        Ok(frame)
    }

    async fn run(
        &self,
        pid: u32,
        deadline: Duration,
        work: impl FnOnce() -> Result<CallToolResult, &'static str> + Send + 'static,
    ) -> Result<CallToolResult, ApiError> {
        let unavailable = |message| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "capture_unavailable",
                message,
                Some(pid),
            )
        };
        let slot = {
            let mut active = self
                .active
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if active.len() >= 2 || !active.insert(pid) {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "capture_busy",
                    "Capture already active for this client or both workers busy",
                    Some(pid),
                ));
            }
            Slot {
                captures: self.clone(),
                pid,
            }
        };
        let (send, receive) = oneshot::channel();
        // Isolate WinRT apartment state and driver waits from Tokio, including on shutdown.
        std::thread::Builder::new()
            .name("frame-capture".into())
            .spawn(move || {
                let result = work();
                drop(slot);
                let _ = send.send(result);
            })
            .map_err(|_| unavailable("Cannot start capture worker"))?;
        tokio::time::timeout(deadline, receive)
            .await
            .map_err(|_| {
                ApiError::new(
                    StatusCode::GATEWAY_TIMEOUT,
                    "capture_timeout",
                    "No frame received before the capture deadline",
                    Some(pid),
                )
            })?
            .map_err(|_| unavailable("Capture worker stopped"))?
            .map_err(unavailable)
    }
}

fn encode(pid: u32, rgb: &[u8]) -> Result<CallToolResult, &'static str> {
    if rgb.len() != WIDTH * HEIGHT * 3 || rgb.iter().all(|&v| v == 0) {
        return Err("Empty or invalid game frame");
    }
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, WIDTH as u32, HEIGHT as u32);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_compression(png::Compression::Fast);
    encoder
        .write_header()
        .and_then(|mut writer| {
            writer.write_image_data(rgb)?;
            writer.finish()
        })
        .map_err(|_| "Cannot encode PNG")?;
    let mut reply = CallToolResult::success(vec![ContentBlock::image(
        STANDARD.encode(bytes),
        "image/png",
    )]);
    reply.structured_content = Some(serde_json::json!({"pid":pid,"width":WIDTH,"height":HEIGHT}));
    Ok(reply)
}

/// Client rectangle in physical pixels within a captured window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Crop {
    left: usize,
    top: usize,
    scale: usize,
}

impl Crop {
    fn rgb<'a>(self, row_at: impl Fn(usize) -> Option<&'a [u8]>) -> Result<Vec<u8>, &'static str> {
        let invalid = "Invalid frame layout";
        if !matches!(self.scale, 1 | 2) {
            return Err(invalid);
        }
        let right = self.left.checked_add(WIDTH * self.scale).ok_or(invalid)?;
        let bottom = self.top.checked_add(HEIGHT * self.scale).ok_or(invalid)?;
        let end = right.checked_mul(4).ok_or(invalid)?;
        let mut rgb = Vec::with_capacity(WIDTH * HEIGHT * 3);
        for y in (self.top..bottom).step_by(self.scale) {
            let row = row_at(y)
                .and_then(|row| row.get(self.left * 4..end))
                .ok_or(invalid)?;
            for pixel in row.chunks_exact(4 * self.scale) {
                rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
            }
        }
        Ok(rgb)
    }
}
