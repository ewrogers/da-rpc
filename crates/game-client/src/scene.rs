//! 7.41's independent scene, before conversion and cursor composition.
use crate::{CLIENT_MAIN_THREAD_ID_RVA, MemoryReader};

const VIDEO_POINTER_RVA: usize = 0x002d_a3a4;
const RED_MASK_RVA: usize = 0x002d_90d8;

#[derive(Debug, PartialEq, Eq)]
pub struct SceneSurface {
    pub address: u32,
    pub red_mask: u16,
}

fn words<const N: usize>(memory: &impl MemoryReader, address: usize) -> Option<[u8; N]> {
    let mut bytes = [0; N];
    memory
        .read(u32::try_from(address).ok()?, &mut bytes)
        .then_some(bytes)
}

fn field(bytes: &[u8], offset: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(offset..offset + 4)?.try_into().ok()?,
    ))
}

/// Resolve on the owning thread only. The caller must consume the borrowed
/// surface before returning to the client, without caching it between ticks.
pub fn surface(memory: &impl MemoryReader, base: usize, thread: u32) -> Option<SceneSurface> {
    if base == 0
        || thread == 0
        || u32::from_le_bytes(words(memory, base.checked_add(CLIENT_MAIN_THREAD_ID_RVA)?)?)
            != thread
    {
        return None;
    }
    // VideoSystem singleton getter 0x42e7e0, allocation branch 0x59409a.
    let video = u32::from_le_bytes(words(memory, base.checked_add(VIDEO_POINTER_RVA)?)?);
    if video == 0 {
        return None;
    }
    let video = words::<0x38>(memory, video as usize)?;
    if field(&video, 0x10)? != 1
        || field(&video, 0x14)? != 1
        || field(&video, 0x1c)? != 640
        || field(&video, 0x20)? != 480
        || field(&video, 0x34)? != 0
    {
        return None;
    }
    let canvas = field(&video, 0x24)?;
    if canvas == 0 {
        return None;
    }
    // render_canvas_attach_surface (0x44aa30) and begin/end (0x44b160).
    // +0xc8 is stale after Unlock. Never use it as the pixel source.
    let canvas = words::<0xf0>(memory, canvas as usize)?;
    if field(&canvas, 0x6c)? != 3
        || field(&canvas, 0x70)? != 0
        || field(&canvas, 0xc4)? != 0
        || field(&canvas, 0xd4)? != 0
        || field(&canvas, 0xe8)? != 640
        || field(&canvas, 0xec)? != 480
    {
        return None;
    }
    let address = field(&canvas, 0xc0)?;
    let red_mask = u16::from_le_bytes(words(memory, base.checked_add(RED_MASK_RVA)?)?);
    if address == 0 || address % 4 != 0 || !matches!(red_mask, 0x7c00 | 0xf800) {
        return None;
    }
    Some(SceneSurface { address, red_mask })
}

#[cfg(test)]
mod tests {
    use super::*;
    const BASE: usize = 0x400000;
    struct Layout {
        video: [u8; 0x38],
        canvas: [u8; 0xf0],
    }
    impl MemoryReader for Layout {
        fn read(&self, address: u32, output: &mut [u8]) -> bool {
            let bytes: &[u8] = match address as usize {
                a if a == BASE + CLIENT_MAIN_THREAD_ID_RVA => &42u32.to_le_bytes(),
                a if a == BASE + VIDEO_POINTER_RVA => &0x1000u32.to_le_bytes(),
                a if a == BASE + RED_MASK_RVA => &0xf800u16.to_le_bytes(),
                0x1000 => &self.video,
                0x2000 => &self.canvas,
                _ => return false,
            };
            output.copy_from_slice(bytes);
            true
        }
    }

    #[test]
    fn rejects_flipping_busy_inactive_and_wrong_thread() {
        let mut layout = Layout {
            video: [0; 0x38],
            canvas: [0; 0xf0],
        };
        for (at, value) in [
            (0x10, 1u32),
            (0x14, 1),
            (0x1c, 640),
            (0x20, 480),
            (0x24, 0x2000),
        ] {
            layout.video[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        for (at, value) in [(0x6c, 3u32), (0xc0, 0x3000), (0xe8, 640), (0xec, 480)] {
            layout.canvas[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(
            surface(&layout, BASE, 42),
            Some(SceneSurface {
                address: 0x3000,
                red_mask: 0xf800
            })
        );
        assert!(surface(&layout, BASE, 43).is_none());
        for at in [0x10, 0x14, 0x1c, 0x20, 0x24, 0x34] {
            layout.video[at] ^= 1;
            assert!(surface(&layout, BASE, 42).is_none());
            layout.video[at] ^= 1;
        }
        for at in [0x6c, 0x70, 0xc0, 0xc4, 0xd4, 0xe8, 0xec] {
            layout.canvas[at] ^= 1;
            assert!(surface(&layout, BASE, 42).is_none());
            layout.canvas[at] ^= 1;
        }
    }
}
