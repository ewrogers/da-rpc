//! One-shot scene transfer, independent of the control pipe's framing and version.
use std::io;

pub const WIDTH: usize = 640;
pub const HEIGHT: usize = 480;
pub const ROW_BYTES: usize = WIDTH * 2;
pub const BYTE_LEN: usize = ROW_BYTES * HEIGHT;
const MAGIC: [u8; 4] = *b"SCN\x01";

#[must_use]
pub fn request(instance: [u8; 16]) -> [u8; 20] {
    let mut bytes = [0; 20];
    bytes[..4].copy_from_slice(&MAGIC);
    bytes[4..].copy_from_slice(&instance);
    bytes
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Format {
    Rgb555,
    Rgb565,
}

#[must_use]
pub fn response(format: Option<Format>) -> [u8; 5] {
    let tag = match format {
        None => 0,
        Some(Format::Rgb555) => 1,
        Some(Format::Rgb565) => 2,
    };
    let [a, b, c, version] = MAGIC;
    [a, b, c, version, tag]
}

pub fn decode_response(header: [u8; 5]) -> io::Result<Option<Format>> {
    for format in [None, Some(Format::Rgb555), Some(Format::Rgb565)] {
        if header == response(format) {
            return Ok(format);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid scene header",
    ))
}

/// Top-down pixels only. No pointers, row padding or cursor overlay.
pub struct Scene {
    pub format: Format,
    pub pixels: Box<[u8; BYTE_LEN]>,
}

#[must_use]
pub fn buffer() -> Box<[u8; BYTE_LEN]> {
    // Touch each page on the requesting worker before the client can see it.
    vec![0xff; BYTE_LEN]
        .into_boxed_slice()
        .try_into()
        .unwrap_or_else(|_| unreachable!())
}

impl Scene {
    #[must_use]
    pub fn into_rgb(self) -> Vec<u8> {
        fn expand5(value: u8) -> u8 {
            let value = value & 31;
            (value << 3) | (value >> 2)
        }
        let mut rgb = Vec::with_capacity(WIDTH * HEIGHT * 3);
        for &pair in self.pixels.as_chunks::<2>().0 {
            let word = u16::from_le_bytes(pair);
            let green = (word >> 5) as u8;
            let (red, green) = match self.format {
                Format::Rgb555 => (word >> 10, expand5(green)),
                Format::Rgb565 => (word >> 11, (green << 2) | ((green & 63) >> 4)),
            };
            rgb.extend_from_slice(&[expand5(red as u8), green, expand5(word as u8)]);
        }
        rgb
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headers_reject_unknown_versions_and_formats() {
        assert_eq!(request([42; 16])[4..], [42; 16]);
        for format in [None, Some(Format::Rgb555), Some(Format::Rgb565)] {
            assert_eq!(decode_response(response(format)).unwrap(), format);
        }
        assert!(decode_response(*b"SCN\x02\x01").is_err());
        assert!(decode_response(*b"SCN\x01\x03").is_err());
    }

    #[test]
    fn expands_little_endian_pixels_without_leaking_the_high_bit() {
        for (format, red, green) in [
            (Format::Rgb555, 0xfc00u16, 0x03e0u16),
            (Format::Rgb565, 0xf800, 0x07e0),
        ] {
            let mut pixels = buffer();
            pixels[..2].copy_from_slice(&red.to_le_bytes());
            pixels[2..4].copy_from_slice(&green.to_le_bytes());
            pixels[BYTE_LEN - 2..].copy_from_slice(&31u16.to_le_bytes());
            let rgb = Scene { format, pixels }.into_rgb();
            assert_eq!(rgb.len(), WIDTH * HEIGHT * 3);
            assert_eq!(rgb[..9], [255, 0, 0, 0, 255, 0, 255, 255, 255]);
            assert_eq!(rgb[rgb.len() - 3..], [0, 0, 255]);
        }
    }
}
