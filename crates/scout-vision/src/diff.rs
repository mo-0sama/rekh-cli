//! Visual regression diffing and delta auto-cropping.
//!
//! Compares reference (`expected`) and target (`actual`) images,
//! highlights pixel differences in bright magenta RGB(255, 0, 128),
//! dims unchanged background by 60%, computes the delta bounding box,
//! and optionally auto-crops to the delta bounding box + padding.

use image::{DynamicImage, GenericImageView, ImageBuffer, Rgba, RgbaImage};
use serde::{Deserialize, Serialize};

/// High-contrast magenta highlight for delta pixels: RGB(255, 0, 128)
pub const DEFAULT_DELTA_COLOR: [u8; 3] = [255, 0, 128];

/// Default color distance threshold: sum of absolute channel differences > 30
pub const DEFAULT_DIFF_THRESHOLD: u32 = 30;

/// Default padding in pixels around the delta bounding box for auto-crop
pub const DEFAULT_CROP_PADDING: u32 = 32;

/// Default background dim factor: 0.40 retains 40% brightness (60% dimming)
pub const DEFAULT_DIM_FACTOR: f32 = 0.4;

/// Axis-aligned bounding box enclosing all detected pixel differences.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BoundingBox {
    pub min_x: u32,
    pub min_y: u32,
    pub max_x: u32,
    pub max_y: u32,
}

impl BoundingBox {
    /// Creates a new BoundingBox with explicit coordinates.
    pub fn new(min_x: u32, min_y: u32, max_x: u32, max_y: u32) -> Self {
        Self {
            min_x,
            min_y,
            max_x,
            max_y,
        }
    }

    /// Width of the bounding box in pixels (inclusive of boundaries).
    pub fn width(&self) -> u32 {
        self.max_x.saturating_sub(self.min_x) + 1
    }

    /// Height of the bounding box in pixels (inclusive of boundaries).
    pub fn height(&self) -> u32 {
        self.max_y.saturating_sub(self.min_y) + 1
    }

    /// Returns the coordinates as a (min_x, min_y, max_x, max_y) tuple.
    pub fn as_tuple(&self) -> (u32, u32, u32, u32) {
        (self.min_x, self.min_y, self.max_x, self.max_y)
    }
}

impl From<(u32, u32, u32, u32)> for BoundingBox {
    fn from(t: (u32, u32, u32, u32)) -> Self {
        Self::new(t.0, t.1, t.2, t.3)
    }
}

/// Statistics describing the visual difference between two images.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiffStats {
    /// Total count of pixels whose color delta exceeded the threshold.
    pub mismatched_pixels: u64,
    /// Total number of pixels evaluated across the comparison canvas.
    pub total_pixels: u64,
    /// Percentage of mismatched pixels: (mismatched / total) * 100.0.
    pub mismatch_percentage: f64,
    /// Bounding box enclosing all mismatched pixels, or None if images match.
    pub bounding_box: Option<BoundingBox>,
}

impl DiffStats {
    /// Returns true if both images are visually identical under the threshold.
    pub fn is_identical(&self) -> bool {
        self.mismatched_pixels == 0
    }
}

/// Configuration options for fine-tuning visual regression diffing.
#[derive(Debug, Clone)]
pub struct DiffOptions {
    /// L1 color distance threshold (|ΔR| + |ΔG| + |ΔB| > threshold).
    pub threshold: u32,
    /// Whether to auto-crop the diff image to the delta bounding box + padding.
    pub crop_delta: bool,
    /// Padding in pixels around the delta bounding box when cropping.
    pub padding: u32,
    /// Dimming multiplier for unchanged background pixels (e.g. 0.4 for 60% dimming).
    pub dim_factor: f32,
    /// RGB color used to highlight delta pixels.
    pub delta_color: [u8; 3],
}

impl Default for DiffOptions {
    fn default() -> Self {
        Self {
            threshold: DEFAULT_DIFF_THRESHOLD,
            crop_delta: true,
            padding: DEFAULT_CROP_PADDING,
            dim_factor: DEFAULT_DIM_FACTOR,
            delta_color: DEFAULT_DELTA_COLOR,
        }
    }
}

/// Compares two images using default settings (threshold=30, dim=60%, magenta highlight)
/// and optionally crops the output to the delta bounding box (+32px padding).
///
/// # Arguments
/// * `expected` - Baseline / reference image
/// * `actual` - Current / rendered image
/// * `crop_delta` - If true, crops output to delta bounding box + 32px padding
///
/// # Returns
/// A tuple of:
/// * `DynamicImage` - Visual diff image with magenta deltas and dimmed background
/// * `DiffStats` - Detailed difference metrics and bounding box
pub fn visual_diff(
    expected: &DynamicImage,
    actual: &DynamicImage,
    crop_delta: bool,
) -> (DynamicImage, DiffStats) {
    let options = DiffOptions {
        crop_delta,
        ..Default::default()
    };
    visual_diff_with_options(expected, actual, &options)
}

/// Compares two images with custom `DiffOptions`.
pub fn visual_diff_with_options(
    expected: &DynamicImage,
    actual: &DynamicImage,
    options: &DiffOptions,
) -> (DynamicImage, DiffStats) {
    let (w_exp, h_exp) = expected.dimensions();
    let (w_act, h_act) = actual.dimensions();

    // Canvas size covers the union of both images
    let width = w_exp.max(w_act);
    let height = h_exp.max(h_act);

    if width == 0 || height == 0 {
        return (
            DynamicImage::ImageRgba8(ImageBuffer::new(0, 0)),
            DiffStats {
                mismatched_pixels: 0,
                total_pixels: 0,
                mismatch_percentage: 0.0,
                bounding_box: None,
            },
        );
    }

    let exp_rgba = expected.to_rgba8();
    let act_rgba = actual.to_rgba8();

    let mut diff_img: RgbaImage = ImageBuffer::new(width, height);

    let mut mismatched_pixels = 0u64;
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0u32;
    let mut max_y = 0u32;

    let delta_rgba = Rgba([
        options.delta_color[0],
        options.delta_color[1],
        options.delta_color[2],
        255,
    ]);

    for y in 0..height {
        for x in 0..width {
            let in_exp = x < w_exp && y < h_exp;
            let in_act = x < w_act && y < h_act;

            if in_exp && in_act {
                let p_exp = exp_rgba.get_pixel(x, y);
                let p_act = act_rgba.get_pixel(x, y);

                let r_diff = (p_exp[0] as i32 - p_act[0] as i32).unsigned_abs();
                let g_diff = (p_exp[1] as i32 - p_act[1] as i32).unsigned_abs();
                let b_diff = (p_exp[2] as i32 - p_act[2] as i32).unsigned_abs();
                let a_diff = (p_exp[3] as i32 - p_act[3] as i32).unsigned_abs();

                let l1_diff = r_diff + g_diff + b_diff;

                if l1_diff > options.threshold || a_diff > options.threshold {
                    mismatched_pixels += 1;
                    min_x = min_x.min(x);
                    min_y = min_y.min(y);
                    max_x = max_x.max(x);
                    max_y = max_y.max(y);
                    diff_img.put_pixel(x, y, delta_rgba);
                } else {
                    // Dim unchanged background by dim_factor (0.40 retains 40% = 60% dimming)
                    let dimmed_r = ((p_act[0] as f32) * options.dim_factor).round() as u8;
                    let dimmed_g = ((p_act[1] as f32) * options.dim_factor).round() as u8;
                    let dimmed_b = ((p_act[2] as f32) * options.dim_factor).round() as u8;
                    diff_img.put_pixel(x, y, Rgba([dimmed_r, dimmed_g, dimmed_b, p_act[3]]));
                }
            } else {
                // Pixel exists in one image but not the other -> counts as mismatch
                mismatched_pixels += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                diff_img.put_pixel(x, y, delta_rgba);
            }
        }
    }

    let total_pixels = (width as u64) * (height as u64);
    let (mismatch_percentage, bounding_box) = if mismatched_pixels > 0 && total_pixels > 0 {
        let pct = (mismatched_pixels as f64 / total_pixels as f64) * 100.0;
        let bbox = BoundingBox::new(min_x, min_y, max_x, max_y);
        (pct, Some(bbox))
    } else {
        (0.0, None)
    };

    let stats = DiffStats {
        mismatched_pixels,
        total_pixels,
        mismatch_percentage,
        bounding_box,
    };

    // Auto-crop if requested and mismatches were detected
    let output_img = if options.crop_delta {
        if let Some(bbox) = stats.bounding_box {
            crop_to_bbox(&diff_img, &bbox, options.padding, width, height)
        } else {
            DynamicImage::ImageRgba8(diff_img)
        }
    } else {
        DynamicImage::ImageRgba8(diff_img)
    };

    (output_img, stats)
}

/// Helper function to crop an image to a bounding box with padding, clamped to canvas boundaries.
fn crop_to_bbox(
    img: &RgbaImage,
    bbox: &BoundingBox,
    padding: u32,
    canvas_w: u32,
    canvas_h: u32,
) -> DynamicImage {
    let crop_x = bbox.min_x.saturating_sub(padding);
    let crop_y = bbox.min_y.saturating_sub(padding);
    let crop_max_x = (bbox.max_x + padding).min(canvas_w.saturating_sub(1));
    let crop_max_y = (bbox.max_y + padding).min(canvas_h.saturating_sub(1));

    let crop_w = (crop_max_x - crop_x) + 1;
    let crop_h = (crop_max_y - crop_y) + 1;

    let cropped_buf = image::imageops::crop_imm(img, crop_x, crop_y, crop_w, crop_h).to_image();
    DynamicImage::ImageRgba8(cropped_buf)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, ImageBuffer, Rgba};

    fn create_solid_image(w: u32, h: u32, color: [u8; 4]) -> DynamicImage {
        let mut img = ImageBuffer::new(w, h);
        for y in 0..h {
            for x in 0..w {
                img.put_pixel(x, y, Rgba(color));
            }
        }
        DynamicImage::ImageRgba8(img)
    }

    #[test]
    fn test_identical_images_produce_zero_diff() {
        let img = create_solid_image(100, 100, [100, 150, 200, 255]);
        let (diff, stats) = visual_diff(&img, &img, false);

        assert_eq!(stats.mismatched_pixels, 0);
        assert_eq!(stats.mismatch_percentage, 0.0);
        assert!(stats.bounding_box.is_none());
        assert!(stats.is_identical());

        assert_eq!(diff.dimensions(), (100, 100));
        let p = diff.to_rgba8().get_pixel(50, 50).0;
        assert_eq!(p, [40, 60, 80, 255]);
    }

    #[test]
    fn test_identical_images_with_crop_delta_does_not_crop() {
        let img = create_solid_image(80, 60, [50, 50, 50, 255]);
        let (diff, stats) = visual_diff(&img, &img, true);

        assert!(stats.is_identical());
        assert_eq!(diff.dimensions(), (80, 60));
    }

    #[test]
    fn test_single_pixel_delta_detection_and_highlight() {
        let expected = create_solid_image(100, 100, [100, 100, 100, 255]);
        let mut actual_buf = expected.to_rgba8();
        actual_buf.put_pixel(40, 60, Rgba([255, 0, 0, 255]));
        let actual = DynamicImage::ImageRgba8(actual_buf);

        let (diff, stats) = visual_diff(&expected, &actual, false);

        assert_eq!(stats.mismatched_pixels, 1);
        assert_eq!(stats.total_pixels, 10_000);
        assert!((stats.mismatch_percentage - 0.01).abs() < 1e-6);

        let bbox = stats.bounding_box.expect("expected bounding box");
        assert_eq!(bbox, BoundingBox::new(40, 60, 40, 60));

        let diff_rgba = diff.to_rgba8();
        assert_eq!(diff_rgba.get_pixel(40, 60).0, [255, 0, 128, 255]);
        assert_eq!(diff_rgba.get_pixel(0, 0).0, [40, 40, 40, 255]);
    }

    #[test]
    fn test_auto_crop_delta_with_padding() {
        let expected = create_solid_image(200, 200, [100, 100, 100, 255]);
        let mut actual_buf = expected.to_rgba8();
        actual_buf.put_pixel(50, 50, Rgba([255, 255, 255, 255]));
        let actual = DynamicImage::ImageRgba8(actual_buf);

        let (cropped_diff, stats) = visual_diff(&expected, &actual, true);

        let bbox = stats.bounding_box.expect("bounding box");
        assert_eq!(bbox, BoundingBox::new(50, 50, 50, 50));

        assert_eq!(cropped_diff.dimensions(), (65, 65));

        let cropped_rgba = cropped_diff.to_rgba8();
        assert_eq!(cropped_rgba.get_pixel(32, 32).0, [255, 0, 128, 255]);
    }

    #[test]
    fn test_boundary_clamping_at_corners() {
        let expected = create_solid_image(100, 100, [0, 0, 0, 255]);
        let mut actual_buf = expected.to_rgba8();
        actual_buf.put_pixel(0, 0, Rgba([255, 255, 255, 255]));
        actual_buf.put_pixel(99, 99, Rgba([255, 255, 255, 255]));
        let actual = DynamicImage::ImageRgba8(actual_buf);

        let (diff, stats) = visual_diff(&expected, &actual, true);

        assert_eq!(stats.mismatched_pixels, 2);
        let bbox = stats.bounding_box.unwrap();
        assert_eq!(bbox, BoundingBox::new(0, 0, 99, 99));

        assert_eq!(diff.dimensions(), (100, 100));
    }

    #[test]
    fn test_sub_threshold_noise_ignored() {
        let expected = create_solid_image(50, 50, [100, 100, 100, 255]);
        let mut actual_buf = expected.to_rgba8();
        actual_buf.put_pixel(25, 25, Rgba([105, 110, 108, 255]));
        let actual = DynamicImage::ImageRgba8(actual_buf);

        let (_, stats) = visual_diff(&expected, &actual, false);

        assert_eq!(stats.mismatched_pixels, 0);
        assert!(stats.is_identical());
    }

    #[test]
    fn test_differing_dimensions_handled_without_panic() {
        let expected = create_solid_image(60, 40, [100, 100, 100, 255]);
        let actual = create_solid_image(40, 60, [100, 100, 100, 255]);

        let (diff, stats) = visual_diff(&expected, &actual, false);

        assert_eq!(stats.total_pixels, 3600);
        assert_eq!(diff.dimensions(), (60, 60));
        assert!(stats.mismatched_pixels > 0);
    }

    #[test]
    fn test_diff_stats_serialization() {
        let stats = DiffStats {
            mismatched_pixels: 42,
            total_pixels: 10_000,
            mismatch_percentage: 0.42,
            bounding_box: Some(BoundingBox::new(10, 20, 30, 40)),
        };

        let json = serde_json::to_string(&stats).expect("serialization");
        let deserialized: DiffStats = serde_json::from_str(&json).expect("deserialization");
        assert_eq!(stats, deserialized);
    }
}
