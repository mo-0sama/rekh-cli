//! GIF and WebP frame intelligence, perceptual hashing, keyframe extraction, and filmstrip collages.
//!
//! Provides 64-bit dHash perceptual hashing, motion bounding box tracking,
//! salience-ranked keyframe extraction, and contact sheet filmstrip generation.

use crate::tile::{snap_to_tile_grid, VisionProvider};
use anyhow::{Context, Result};
use image::{
    imageops::{self, FilterType},
    AnimationDecoder, DynamicImage, GenericImageView, GrayImage, ImageFormat, Rgb, RgbImage,
};
use std::io::Cursor;
use std::path::Path;

/// Decodes every frame of a GIF or animated WebP (composited RGBA, in order). Any other
/// format decodes as a single-frame sequence, so callers can treat all images uniformly.
pub fn decode_frames(path: &Path) -> Result<Vec<DynamicImage>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    decode_frames_from_bytes(&bytes)
}

/// Same as [`decode_frames`] for in-memory bytes.
pub fn decode_frames_from_bytes(bytes: &[u8]) -> Result<Vec<DynamicImage>> {
    let format = image::guess_format(bytes).context("unrecognised image format")?;
    let frames = match format {
        ImageFormat::Gif => {
            let dec = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?;
            dec.into_frames().collect_frames()?
        }
        ImageFormat::WebP => {
            let dec = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))?;
            dec.into_frames().collect_frames()?
        }
        _ => return Ok(vec![image::load_from_memory_with_format(bytes, format)?]),
    };
    Ok(frames
        .into_iter()
        .map(|f| DynamicImage::ImageRgba8(f.into_buffer()))
        .collect())
}

/// Computes a fast 64-bit perceptual difference hash (dHash) by resizing to 9x8 grayscale
/// and comparing adjacent horizontal pixels.
pub fn compute_dhash(img: &DynamicImage) -> u64 {
    let small: GrayImage = img.resize_exact(9, 8, FilterType::Triangle).to_luma8();
    let mut hash = 0u64;
    let mut bit = 0;
    for y in 0..8 {
        for x in 0..8 {
            let left = small.get_pixel(x, y)[0];
            let right = small.get_pixel(x + 1, y)[0];
            if left > right {
                hash |= 1u64 << bit;
            }
            bit += 1;
        }
    }
    hash
}

/// Interface alias matching specification contract `dhash(img: &DynamicImage) -> u64`.
pub fn dhash(img: &DynamicImage) -> u64 {
    compute_dhash(img)
}

/// Computes the Hamming distance (number of differing bits) between two 64-bit perceptual hashes.
#[inline]
pub fn hamming_distance(h1: u64, h2: u64) -> u32 {
    (h1 ^ h2).count_ones()
}

/// Computes normalized pixel change ratio [0.0, 1.0] and motion bounding box on a 128x128 thumbnail.
///
/// Returns `(delta_ratio, Option<(min_x, min_y, max_x, max_y)>)`.
pub fn compute_frame_delta(
    prev: &DynamicImage,
    curr: &DynamicImage,
) -> (f32, Option<(u32, u32, u32, u32)>) {
    let (w, h) = curr.dimensions();
    if w == 0 || h == 0 {
        return (0.0, None);
    }

    let p_gray = prev.resize_exact(128, 128, FilterType::Nearest).to_luma8();
    let c_gray = curr.resize_exact(128, 128, FilterType::Nearest).to_luma8();

    let mut changed_pixels = 0u32;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (128u32, 128u32, 0u32, 0u32);

    for y in 0..128 {
        for x in 0..128 {
            let diff = (p_gray.get_pixel(x, y)[0] as i16 - c_gray.get_pixel(x, y)[0] as i16)
                .unsigned_abs();
            if diff > 18 {
                changed_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
            }
        }
    }

    let ratio = changed_pixels as f32 / (128.0 * 128.0);
    let bbox = if changed_pixels > 0 {
        Some((
            (min_x * w) / 128,
            (min_y * h) / 128,
            (((max_x + 1) * w).div_ceil(128)).min(w),
            (((max_y + 1) * h).div_ceil(128)).min(h),
        ))
    } else {
        None
    };
    (ratio, bbox)
}

/// Extracts representative keyframes from an image frame sequence.
///
/// Guaranteed invariants:
/// - Always preserves initial frame F_0 and final frame F_{N-1} (when frames.len() >= 2).
/// - Preserves chronological order.
/// - Caps total keyframes at `max_frames`.
pub fn extract_keyframes(frames: &[DynamicImage], max_frames: usize) -> Vec<DynamicImage> {
    extract_keyframes_with_threshold(frames, max_frames, 0.02)
}

/// Extracts keyframes using a custom change ratio threshold `tau_diff`.
pub fn extract_keyframes_with_threshold(
    frames: &[DynamicImage],
    max_frames: usize,
    tau_diff: f32,
) -> Vec<DynamicImage> {
    let n = frames.len();
    if n == 0 || max_frames == 0 {
        return Vec::new();
    }
    if n <= max_frames {
        return frames.to_vec();
    }
    if max_frames == 1 {
        return vec![frames[0].clone()];
    }

    struct Candidate {
        index: usize,
        delta_ratio: f32,
    }

    let mut intermediate_candidates: Vec<Candidate> = Vec::new();
    let mut last_kept_idx = 0;
    let mut last_kept_hash = compute_dhash(&frames[0]);

    for k in 1..n - 1 {
        let curr_hash = compute_dhash(&frames[k]);
        let ham = hamming_distance(curr_hash, last_kept_hash);
        let (delta_ratio, _) = compute_frame_delta(&frames[last_kept_idx], &frames[k]);

        if ham >= 4 || delta_ratio >= tau_diff {
            intermediate_candidates.push(Candidate {
                index: k,
                delta_ratio,
            });
            last_kept_idx = k;
            last_kept_hash = curr_hash;
        }
    }

    let max_intermediate = max_frames.saturating_sub(2);
    let selected_indices: Vec<usize> = if intermediate_candidates.len() > max_intermediate {
        // Sort descending by transition magnitude
        intermediate_candidates.sort_by(|a, b| b.delta_ratio.total_cmp(&a.delta_ratio));
        intermediate_candidates.truncate(max_intermediate);
        // Restore chronological sequence
        intermediate_candidates.sort_by_key(|c| c.index);
        intermediate_candidates
            .into_iter()
            .map(|c| c.index)
            .collect()
    } else {
        intermediate_candidates
            .into_iter()
            .map(|c| c.index)
            .collect()
    };

    let mut result = Vec::with_capacity(2 + selected_indices.len());
    result.push(frames[0].clone());
    for idx in selected_indices {
        result.push(frames[idx].clone());
    }
    result.push(frames[n - 1].clone());

    result
}

/// Embedded 8x8 bitmap font for deterministic rendering without external font file dependencies.
fn draw_char_8x8(img: &mut RgbImage, c: char, x0: u32, y0: u32, color: Rgb<u8>) {
    let glyph: [u8; 8] = match c {
        '#' => [0x24, 0x24, 0x7E, 0x24, 0x7E, 0x24, 0x24, 0x00],
        '0' => [0x3C, 0x66, 0x6E, 0x76, 0x66, 0x66, 0x3C, 0x00],
        '1' => [0x18, 0x38, 0x18, 0x18, 0x18, 0x18, 0x7E, 0x00],
        '2' => [0x3C, 0x66, 0x06, 0x1C, 0x30, 0x60, 0x7E, 0x00],
        '3' => [0x3C, 0x66, 0x06, 0x1C, 0x06, 0x66, 0x3C, 0x00],
        '4' => [0x0C, 0x1C, 0x34, 0x64, 0x7E, 0x04, 0x04, 0x00],
        '5' => [0x7E, 0x60, 0x7C, 0x06, 0x06, 0x66, 0x3C, 0x00],
        '6' => [0x1C, 0x30, 0x60, 0x7C, 0x66, 0x66, 0x3C, 0x00],
        '7' => [0x7E, 0x06, 0x0C, 0x18, 0x30, 0x30, 0x30, 0x00],
        '8' => [0x3C, 0x66, 0x66, 0x3C, 0x66, 0x66, 0x3C, 0x00],
        '9' => [0x3C, 0x66, 0x66, 0x3E, 0x06, 0x0C, 0x38, 0x00],
        '(' => [0x0C, 0x18, 0x30, 0x30, 0x30, 0x18, 0x0C, 0x00],
        ')' => [0x30, 0x18, 0x0C, 0x0C, 0x0C, 0x18, 0x30, 0x00],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x30, 0x30, 0x00],
        ':' => [0x00, 0x30, 0x30, 0x00, 0x30, 0x30, 0x00, 0x00],
        '-' => [0x00, 0x00, 0x00, 0x7E, 0x00, 0x00, 0x00, 0x00],
        's' => [0x00, 0x00, 0x3C, 0x60, 0x3C, 0x06, 0x7C, 0x00],
        'f' => [0x1C, 0x30, 0x78, 0x30, 0x30, 0x30, 0x30, 0x00],
        'p' => [0x00, 0x00, 0x6C, 0x36, 0x36, 0x3C, 0x30, 0x30],
        ' ' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
        _ => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00],
    };

    let (iw, ih) = img.dimensions();
    for (row, byte) in glyph.iter().enumerate() {
        for col in 0..8 {
            if (byte & (0x80 >> col)) != 0 {
                let px = x0 + col;
                let py = y0 + row as u32;
                if px < iw && py < ih {
                    img.put_pixel(px, py, color);
                }
            }
        }
    }
}

/// Draws a text string onto an image canvas using the embedded 8x8 font.
fn draw_string_8x8(img: &mut RgbImage, text: &str, x0: u32, y0: u32, color: Rgb<u8>) {
    let mut cur_x = x0;
    for c in text.chars() {
        draw_char_8x8(img, c, cur_x, y0, color);
        cur_x += 8;
    }
}

/// Stitches extracted keyframes into a structured contact sheet filmstrip collage.
pub fn create_filmstrip(keyframes: &[DynamicImage]) -> DynamicImage {
    if keyframes.is_empty() {
        return DynamicImage::ImageRgb8(RgbImage::new(1, 1));
    }

    let k = keyframes.len();
    let cols = (k as u32).min(4);
    let rows = (k as u32).div_ceil(cols);

    // Use dimensions of first frame as base tile size
    let (tw, th) = keyframes[0].dimensions();
    let border = 2u32;
    let gap = 4u32;

    let total_w = cols * tw + (cols + 1) * gap;
    let total_h = rows * th + (rows + 1) * gap;
    let mut canvas = RgbImage::from_pixel(total_w, total_h, Rgb([20, 20, 24]));

    for (idx, frame) in keyframes.iter().enumerate() {
        let col = (idx as u32) % cols;
        let row = (idx as u32) / cols;

        let tile_x = gap + col * (tw + gap);
        let tile_y = gap + row * (th + gap);

        // Resize frame if dimensions vary
        let rgb_frame = if frame.dimensions() == (tw, th) {
            frame.to_rgb8()
        } else {
            frame.resize_exact(tw, th, FilterType::Triangle).to_rgb8()
        };

        // Copy tile to canvas
        imageops::replace(&mut canvas, &rgb_frame, tile_x as i64, tile_y as i64);

        // Draw 2px frame border
        let border_color = Rgb([80, 80, 95]);
        for x in tile_x..(tile_x + tw) {
            for b in 0..border {
                canvas.put_pixel(x, tile_y + b, border_color);
                canvas.put_pixel(x, tile_y + th - 1 - b, border_color);
            }
        }
        for y in tile_y..(tile_y + th) {
            for b in 0..border {
                canvas.put_pixel(tile_x + b, y, border_color);
                canvas.put_pixel(tile_x + tw - 1 - b, y, border_color);
            }
        }

        // Highlight motion bbox from previous frame in magenta
        if idx > 0 {
            let (_, bbox) = compute_frame_delta(&keyframes[idx - 1], frame);
            if let Some((bx1, by1, bx2, by2)) = bbox {
                let magenta = Rgb([255, 0, 128]);
                let mx1 = (tile_x + bx1).min(tile_x + tw - 1);
                let my1 = (tile_y + by1).min(tile_y + th - 1);
                let mx2 = (tile_x + bx2).min(tile_x + tw - 1);
                let my2 = (tile_y + by2).min(tile_y + th - 1);

                for x in mx1..=mx2 {
                    canvas.put_pixel(x, my1, magenta);
                    canvas.put_pixel(x, my2, magenta);
                }
                for y in my1..=my2 {
                    canvas.put_pixel(mx1, y, magenta);
                    canvas.put_pixel(mx2, y, magenta);
                }
            }
        }

        // Render pill badge in top-left corner
        let label = format!("#{}", idx + 1);
        let badge_w = (label.len() as u32 * 8) + 10;
        let badge_h = 16u32;
        let badge_x = tile_x + 6;
        let badge_y = tile_y + 6;

        let badge_bg = Rgb([15, 15, 18]);
        for px in badge_x..(badge_x + badge_w) {
            for py in badge_y..(badge_y + badge_h) {
                if px < total_w && py < total_h && px < tile_x + tw && py < tile_y + th {
                    canvas.put_pixel(px, py, badge_bg);
                }
            }
        }
        draw_string_8x8(
            &mut canvas,
            &label,
            badge_x + 5,
            badge_y + 4,
            Rgb([255, 255, 255]),
        );
    }

    // Pass through tile snapping so entire filmstrip fits within OpenAI max 2 tiles
    let dynamic = DynamicImage::ImageRgb8(canvas);
    let (snapped, _) = snap_to_tile_grid(&dynamic, VisionProvider::OpenAi, 2);
    snapped
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, Rgb, RgbImage};

    #[test]
    fn decode_frames_reads_every_gif_frame() {
        use image::codecs::gif::GifEncoder;
        use image::{Delay, Frame, RgbaImage};

        let mut buf = Vec::new();
        {
            let mut enc = GifEncoder::new(&mut buf);
            for shade in [0u8, 120, 250] {
                let img = RgbaImage::from_pixel(16, 16, image::Rgba([shade, shade, 0, 255]));
                enc.encode_frame(Frame::from_parts(
                    img,
                    0,
                    0,
                    Delay::from_numer_denom_ms(50, 1),
                ))
                .unwrap();
            }
        }
        let frames = decode_frames_from_bytes(&buf).unwrap();
        assert_eq!(frames.len(), 3);
        let kfs = extract_keyframes(&frames, 6);
        assert_eq!(kfs.len(), 3);
        let sheet = create_filmstrip(&kfs);
        assert!(sheet.width() > 16);
    }

    #[test]
    fn decode_frames_single_png_is_one_frame() {
        let mut buf = Vec::new();
        DynamicImage::ImageRgb8(RgbImage::new(4, 4))
            .write_to(&mut Cursor::new(&mut buf), ImageFormat::Png)
            .unwrap();
        assert_eq!(decode_frames_from_bytes(&buf).unwrap().len(), 1);
    }

    #[test]
    fn test_dhash_identical_images() {
        let mut img1 = RgbImage::new(100, 100);
        for x in 0..100 {
            for y in 0..100 {
                img1.put_pixel(x, y, Rgb([(x * 2) as u8, (y * 2) as u8, 128]));
            }
        }
        let d1 = DynamicImage::ImageRgb8(img1.clone());
        let d2 = DynamicImage::ImageRgb8(img1);

        let h1 = compute_dhash(&d1);
        let h2 = compute_dhash(&d2);

        assert_eq!(h1, h2);
        assert_eq!(hamming_distance(h1, h2), 0);
    }

    #[test]
    fn test_dhash_near_images() {
        let mut img1 = RgbImage::new(100, 100);
        for x in 0..100 {
            for y in 0..100 {
                img1.put_pixel(x, y, Rgb([x as u8, y as u8, 0]));
            }
        }
        let mut img2 = img1.clone();
        img2.put_pixel(50, 50, Rgb([255, 255, 255]));

        let d1 = DynamicImage::ImageRgb8(img1);
        let d2 = DynamicImage::ImageRgb8(img2);

        let h1 = compute_dhash(&d1);
        let h2 = compute_dhash(&d2);

        assert!(hamming_distance(h1, h2) <= 1);
    }

    #[test]
    fn test_dhash_divergent_images() {
        let mut img1 = RgbImage::new(100, 100);
        let mut img2 = RgbImage::new(100, 100);
        for x in 0..100 {
            for y in 0..100 {
                img1.put_pixel(x, y, Rgb([(200 - (x * 2)) as u8, 0, 0]));
                img2.put_pixel(x, y, Rgb([(x * 2) as u8, 0, 0]));
            }
        }
        let d1 = DynamicImage::ImageRgb8(img1);
        let d2 = DynamicImage::ImageRgb8(img2);

        let dist = hamming_distance(compute_dhash(&d1), compute_dhash(&d2));
        assert!(
            dist >= 10,
            "Expected significant hamming distance, got {dist}"
        );
    }

    #[test]
    fn test_compute_frame_delta_no_change() {
        let img = DynamicImage::ImageRgb8(RgbImage::from_pixel(64, 64, Rgb([100, 100, 100])));
        let (ratio, bbox) = compute_frame_delta(&img, &img);
        assert_eq!(ratio, 0.0);
        assert!(bbox.is_none());
    }

    #[test]
    fn test_compute_frame_delta_with_motion() {
        let prev = DynamicImage::ImageRgb8(RgbImage::from_pixel(128, 128, Rgb([0, 0, 0])));
        let mut curr_img = RgbImage::from_pixel(128, 128, Rgb([0, 0, 0]));
        for x in 48..80 {
            for y in 48..80 {
                curr_img.put_pixel(x, y, Rgb([255, 255, 255]));
            }
        }
        let curr = DynamicImage::ImageRgb8(curr_img);
        let (ratio, bbox) = compute_frame_delta(&prev, &curr);

        assert!(ratio > 0.05 && ratio < 0.10);
        assert!(bbox.is_some());
        let (x1, y1, x2, y2) = bbox.unwrap();
        assert!(x1 <= 48 && x2 >= 80);
        assert!(y1 <= 48 && y2 >= 80);
    }

    #[test]
    fn test_extract_keyframes_anchoring_and_budget() {
        let mut frames = Vec::new();
        frames.push(DynamicImage::ImageRgb8(RgbImage::from_pixel(
            64,
            64,
            Rgb([0, 0, 0]),
        )));
        for i in 1..=5 {
            frames.push(DynamicImage::ImageRgb8(RgbImage::from_pixel(
                64,
                64,
                Rgb([i * 10, 0, 0]),
            )));
        }
        frames.push(DynamicImage::ImageRgb8(RgbImage::from_pixel(
            64,
            64,
            Rgb([255, 255, 255]),
        )));
        frames.push(DynamicImage::ImageRgb8(RgbImage::from_pixel(
            64,
            64,
            Rgb([200, 200, 200]),
        )));

        let keyframes = extract_keyframes(&frames, 4);

        assert!(keyframes.len() <= 4);
        assert!(keyframes.len() >= 2);
        assert_eq!(compute_dhash(&keyframes[0]), compute_dhash(&frames[0]));
        assert_eq!(
            compute_dhash(keyframes.last().unwrap()),
            compute_dhash(frames.last().unwrap())
        );
    }

    #[test]
    fn test_create_filmstrip_layout() {
        let f1 = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([255, 0, 0])));
        let f2 = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([0, 255, 0])));
        let f3 = DynamicImage::ImageRgb8(RgbImage::from_pixel(100, 100, Rgb([0, 0, 255])));

        let strip = create_filmstrip(&[f1, f2, f3]);
        let (sw, sh) = strip.dimensions();

        assert!(sw > 0 && sh > 0);
        assert!(sw <= 1024 && sh <= 1024);
    }
}
