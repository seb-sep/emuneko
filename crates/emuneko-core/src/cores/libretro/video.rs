//! libretro's pixel formats to RGBA8.

use libretro_sys as r;

/// Bytes per pixel of a `retro_pixel_format` we convert, or `None`.
pub(super) fn bytes_per_pixel(format: u32) -> Option<usize> {
    match format {
        r::retro_pixel_format_RETRO_PIXEL_FORMAT_0RGB1555
        | r::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565 => Some(2),
        r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888 => Some(4),
        _ => None,
    }
}

/// Widen a 5-bit channel to 8 bits.
fn c5(v: u16) -> u8 {
    ((v << 3) | (v >> 2)) as u8
}

/// Widen a 6-bit channel to 8 bits.
fn c6(v: u16) -> u8 {
    ((v << 2) | (v >> 4)) as u8
}

/// Convert `h` rows of `w` pixels in `format`, `pitch` bytes apart in
/// `src` (the last row needs no padding), to `out` as packed opaque RGBA8.
/// False (and `out` untouched) for a format we don't convert or a `src`
/// too short.
pub(super) fn convert(
    format: u32,
    src: &[u8],
    w: usize,
    h: usize,
    pitch: usize,
    out: &mut Vec<u8>,
) -> bool {
    let Some(bpp) = bytes_per_pixel(format) else {
        return false;
    };
    if w == 0 || h == 0 || pitch < w * bpp || src.len() < (h - 1) * pitch + w * bpp {
        return false;
    }
    out.resize(w * h * 4, 0);
    for y in 0..h {
        let row = &src[y * pitch..y * pitch + w * bpp];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        match format {
            r::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565 => {
                for (px, o) in row.chunks_exact(2).zip(dst.chunks_exact_mut(4)) {
                    let px = u16::from_ne_bytes([px[0], px[1]]);
                    o.copy_from_slice(&[c5(px >> 11 & 31), c6(px >> 5 & 63), c5(px & 31), 0xFF]);
                }
            }
            r::retro_pixel_format_RETRO_PIXEL_FORMAT_0RGB1555 => {
                for (px, o) in row.chunks_exact(2).zip(dst.chunks_exact_mut(4)) {
                    let px = u16::from_ne_bytes([px[0], px[1]]);
                    o.copy_from_slice(&[c5(px >> 10 & 31), c5(px >> 5 & 31), c5(px & 31), 0xFF]);
                }
            }
            _ => {
                for (px, o) in row.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                    let px = u32::from_ne_bytes([px[0], px[1], px[2], px[3]]);
                    o.copy_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
                }
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const RGB565: u32 = r::retro_pixel_format_RETRO_PIXEL_FORMAT_RGB565;
    const XRGB8888: u32 = r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB8888;
    const RGB1555: u32 = r::retro_pixel_format_RETRO_PIXEL_FORMAT_0RGB1555;

    fn bytes16(px: &[u16]) -> Vec<u8> {
        px.iter().flat_map(|p| p.to_ne_bytes()).collect()
    }

    #[test]
    fn rgb565() {
        let src = bytes16(&[0xF800, 0x07E0, 0x001F, 0xFFFF, 0x0000, 0x8410]);
        let mut out = vec![];
        assert!(convert(RGB565, &src, 3, 2, 6, &mut out));
        assert_eq!(
            out,
            [
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, // red green blue
                255, 255, 255, 255, 0, 0, 0, 255, 132, 130, 132, 255, // white black grey
            ]
        );
    }

    #[test]
    fn rgb1555_ignores_the_top_bit() {
        let src = bytes16(&[0x7C00, 0x03E0, 0x001F, 0xFFFF]);
        let mut out = vec![];
        assert!(convert(RGB1555, &src, 4, 1, 8, &mut out));
        assert_eq!(
            out,
            [
                255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255
            ]
        );
    }

    #[test]
    fn xrgb8888_ignores_x() {
        let px = |v: u32| v.to_ne_bytes();
        let src: Vec<u8> = [0x00FF8000u32, 0xFF010203]
            .iter()
            .flat_map(|v| px(*v))
            .collect();
        let mut out = vec![];
        assert!(convert(XRGB8888, &src, 2, 1, 8, &mut out));
        assert_eq!(out, [0xFF, 0x80, 0x00, 255, 1, 2, 3, 255]);
    }

    #[test]
    fn pitch_skips_the_padding_and_the_last_row_needs_none() {
        // Two rows of two RGB565 pixels, 8 bytes apart; the padding is
        // garbage, and the buffer ends right after the last pixel.
        let mut src = bytes16(&[0xF800, 0x07E0]);
        src.extend([0xAA; 4]);
        src.extend(bytes16(&[0x001F, 0xFFFF]));
        let mut out = vec![];
        assert!(convert(RGB565, &src, 2, 2, 8, &mut out));
        assert_eq!(&out[8..12], [0, 0, 255, 255]);
        assert_eq!(&out[..4], [255, 0, 0, 255]);
    }

    #[test]
    fn bad_input_is_refused() {
        let mut out = vec![1, 2, 3];
        assert!(!convert(RGB565, &[0; 7], 2, 2, 4, &mut out), "too short");
        assert!(
            !convert(RGB565, &[0; 8], 2, 2, 2, &mut out),
            "pitch under a row"
        );
        let xrgb2101010 = r::retro_pixel_format_RETRO_PIXEL_FORMAT_XRGB2101010;
        assert!(!convert(xrgb2101010, &[0; 8], 2, 1, 8, &mut out));
        assert_eq!(out, [1, 2, 3], "untouched");
    }
}
