//! PNG texture decoding for asset import.

use std::io::Cursor;

/// An 8-bit, unpremultiplied RGBA texture. Pixels are in PNG row order.
#[derive(Debug, PartialEq, Eq)]
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// Whether the PNG explicitly contains an sRGB chunk. Absence does not imply linear color.
    pub srgb: bool,
}

/// Decode a PNG into RGBA8 without applying a color-space conversion.
pub fn decode_png(bytes: &[u8]) -> Result<Texture, png::DecodingError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info()?;
    let srgb = reader.info().srgb.is_some();
    let mut data = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut data)?;
    let data = &data[..frame.buffer_size()];
    let mut rgba = Vec::with_capacity((frame.width as usize) * (frame.height as usize) * 4);
    match frame.color_type {
        png::ColorType::Rgba => rgba.extend_from_slice(data),
        png::ColorType::Rgb => {
            for p in data.chunks_exact(3) {
                rgba.extend_from_slice(&[p[0], p[1], p[2], 255]);
            }
        }
        png::ColorType::Grayscale => {
            for &v in data {
                rgba.extend_from_slice(&[v, v, v, 255]);
            }
        }
        png::ColorType::GrayscaleAlpha => {
            for p in data.chunks_exact(2) {
                rgba.extend_from_slice(&[p[0], p[0], p[0], p[1]]);
            }
        }
        png::ColorType::Indexed => unreachable!("EXPAND converts indexed PNGs"),
    }
    Ok(Texture {
        width: frame.width,
        height: frame.height,
        rgba,
        srgb,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(color: png::ColorType, pixels: &[u8], srgb: bool) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 2, 1);
            encoder.set_color(color);
            encoder.set_depth(png::BitDepth::Eight);
            if srgb {
                encoder.set_source_srgb(png::SrgbRenderingIntent::Perceptual);
            }
            encoder
                .write_header()
                .unwrap()
                .write_image_data(pixels)
                .unwrap();
        }
        bytes
    }

    #[test]
    fn rgba_and_srgb_are_preserved() {
        let pixels = [1, 2, 3, 4, 250, 128, 42, 255];
        assert_eq!(
            decode_png(&fixture(png::ColorType::Rgba, &pixels, true)).unwrap(),
            Texture {
                width: 2,
                height: 1,
                rgba: pixels.to_vec(),
                srgb: true,
            }
        );
    }

    #[test]
    fn png_rows_remain_in_source_order() {
        let pixels = [
            255, 0, 0, 255, // top row
            0, 0, 255, 255, // bottom row
        ];
        let mut bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut bytes, 1, 2);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&pixels)
                .unwrap();
        }

        let texture = decode_png(&bytes).unwrap();
        assert_eq!((texture.width, texture.height), (1, 2));
        assert_eq!(texture.rgba, pixels);
    }

    #[test]
    fn rgb_and_grayscale_expand_to_rgba() {
        let rgb = decode_png(&fixture(png::ColorType::Rgb, &[1, 2, 3, 4, 5, 6], false)).unwrap();
        assert_eq!(rgb.rgba, [1, 2, 3, 255, 4, 5, 6, 255]);
        assert!(!rgb.srgb);
        let gray = decode_png(&fixture(
            png::ColorType::GrayscaleAlpha,
            &[7, 8, 9, 10],
            false,
        ))
        .unwrap();
        assert_eq!(gray.rgba, [7, 7, 7, 8, 9, 9, 9, 10]);
    }

    #[test]
    fn original_mun_texture_when_available() {
        let Some(root) = crate::install_root() else {
            return;
        };
        let path = root.join("Assets/Texture2D/NewMunSurfaceMapDiffuse.png");
        let Ok(bytes) = std::fs::read(&path) else {
            return;
        };
        let texture = decode_png(&bytes).unwrap();
        assert!(texture.width > 0 && texture.height > 0);
        assert_eq!(
            texture.rgba.len(),
            texture.width as usize * texture.height as usize * 4
        );
    }

    #[test]
    fn invalid_and_truncated_data_are_rejected() {
        assert!(decode_png(b"not a PNG").is_err());
        let mut bytes = fixture(png::ColorType::Rgb, &[1, 2, 3, 4, 5, 6], false);
        bytes.truncate(bytes.len() / 2);
        assert!(decode_png(&bytes).is_err());
    }
}
