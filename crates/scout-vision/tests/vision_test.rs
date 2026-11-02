use image::{DynamicImage, GenericImageView, ImageBuffer, Rgb, RgbImage, Rgba};
use scout_vision::{
    compute_dhash, compute_frame_delta, create_filmstrip, dhash, estimate_vision_tokens,
    extract_keyframes, hamming_distance, snap_to_tile_grid, visual_diff, BoundingBox, DiffStats,
    VisionProvider,
};

fn create_solid_rgba(w: u32, h: u32, color: [u8; 4]) -> DynamicImage {
    let mut img = ImageBuffer::new(w, h);
    for y in 0..h {
        for x in 0..w {
            img.put_pixel(x, y, Rgba(color));
        }
    }
    DynamicImage::ImageRgba8(img)
}

fn create_solid_rgb(w: u32, h: u32, color: [u8; 3]) -> DynamicImage {
    let mut img = ImageBuffer::new(w, h);
    for y in 0..h {
        for x in 0..w {
            img.put_pixel(x, y, Rgb(color));
        }
    }
    DynamicImage::ImageRgb8(img)
}

#[test]
fn test_dhash_perceptual_stability() {
    let base = create_solid_rgb(120, 120, [100, 150, 200]);
    let h_base = dhash(&base);

    // Identical image has 0 distance
    let same = create_solid_rgb(120, 120, [100, 150, 200]);
    assert_eq!(hamming_distance(h_base, dhash(&same)), 0);

    // Minor single-pixel perturbation has small distance <= 2
    let mut perturbed_buf = base.to_rgb8();
    perturbed_buf.put_pixel(60, 60, Rgb([255, 255, 255]));
    let perturbed = DynamicImage::ImageRgb8(perturbed_buf);
    assert!(hamming_distance(h_base, compute_dhash(&perturbed)) <= 2);

    // Decreasing gradient image has significant distance (bits are 1 where left > right)
    let mut grad_buf = RgbImage::new(120, 120);
    for y in 0..120 {
        for x in 0..120 {
            grad_buf.put_pixel(x, y, Rgb([(200 - x) as u8, 0, 0]));
        }
    }
    let grad = DynamicImage::ImageRgb8(grad_buf);
    assert!(hamming_distance(h_base, dhash(&grad)) >= 4);

    // Verify token estimation
    assert_eq!(
        estimate_vision_tokens(512, 512, VisionProvider::OpenAi),
        255
    );
}

#[test]
fn test_frame_delta_and_motion_tracking() {
    let prev = create_solid_rgb(128, 128, [10, 10, 10]);
    let mut curr_buf = prev.to_rgb8();

    // No motion
    let (zero_ratio, zero_bbox) = compute_frame_delta(&prev, &prev);
    assert_eq!(zero_ratio, 0.0);
    assert!(zero_bbox.is_none());

    // Introduce motion box in center [40..80, 40..80]
    for y in 40..80 {
        for x in 40..80 {
            curr_buf.put_pixel(x, y, Rgb([240, 240, 240]));
        }
    }
    let curr = DynamicImage::ImageRgb8(curr_buf);
    let (ratio, bbox) = compute_frame_delta(&prev, &curr);

    assert!(ratio > 0.05);
    let (bx1, by1, bx2, by2) = bbox.expect("expected motion bbox");
    assert!(bx1 <= 40 && bx2 >= 80);
    assert!(by1 <= 40 && by2 >= 80);
}

#[test]
fn test_extract_keyframes_invariants() {
    let mut frames = Vec::new();
    // F0: initial
    frames.push(create_solid_rgb(64, 64, [0, 0, 0]));
    // Intermediate frames with small shifts
    for i in 1..=8 {
        frames.push(create_solid_rgb(64, 64, [i * 12, 0, 0]));
    }
    // Final frame
    frames.push(create_solid_rgb(64, 64, [255, 255, 255]));

    let max_frames = 5;
    let keyframes = extract_keyframes(&frames, max_frames);

    assert!(keyframes.len() <= max_frames);
    assert!(keyframes.len() >= 2);
    // Boundary anchoring: F0 and FN-1 must match
    assert_eq!(dhash(&keyframes[0]), dhash(&frames[0]));
    assert_eq!(
        dhash(keyframes.last().unwrap()),
        dhash(frames.last().unwrap())
    );
}

#[test]
fn test_filmstrip_collage_geometry() {
    let frames = vec![
        create_solid_rgb(80, 60, [200, 50, 50]),
        create_solid_rgb(80, 60, [50, 200, 50]),
        create_solid_rgb(80, 60, [50, 50, 200]),
        create_solid_rgb(80, 60, [200, 200, 50]),
    ];

    let filmstrip = create_filmstrip(&frames);
    let (fw, fh) = filmstrip.dimensions();

    assert!(fw > 0 && fh > 0);
    // Filmstrip is tile-snapped for OpenAI 2 tiles (max 1024x1024)
    assert!(fw <= 1024);
    assert!(fh <= 1024);
}

#[test]
fn test_tile_snapping_513px_trap_elimination() {
    let img = create_solid_rgb(513, 513, [128, 128, 128]);
    let (fitted, report) = snap_to_tile_grid(&img, VisionProvider::OpenAi, 2);

    assert_eq!(report.original_dims, (513, 513));
    assert_eq!(report.fitted_dims, (512, 512));
    assert_eq!(fitted.dimensions(), (512, 512));

    // 513x513 needs 2x2=4 tiles = 85 + 4*170 = 765 tokens
    assert_eq!(report.estimated_tokens_before, 765);
    // 512x512 needs 1x1=1 tile = 85 + 170 = 255 tokens
    assert_eq!(report.estimated_tokens_after, 255);
    assert_eq!(report.token_savings(), 510);
    assert!(report.is_snapped());
    assert!((report.savings_percentage() - (510.0 / 765.0 * 100.0)).abs() < 1e-4);
}

#[test]
fn test_tile_snapping_gemini_provider() {
    let img = create_solid_rgb(770, 770, [100, 100, 100]);
    let (fitted, report) = snap_to_tile_grid(&img, VisionProvider::Gemini, 2);

    assert_eq!(report.original_dims, (770, 770));
    assert_eq!(report.fitted_dims, (768, 768));
    assert_eq!(fitted.dimensions(), (768, 768));
    assert_eq!(report.estimated_tokens_before, 1032);
    assert_eq!(report.estimated_tokens_after, 258);
    assert_eq!(report.token_savings(), 774);
}

#[test]
fn test_tile_snapping_exceeding_tolerance_retains_fidelity() {
    // 620 % 512 = 108 -> 108 / 512 = 21.1% > 18% tolerance: keep dimensions
    let img = create_solid_rgb(620, 620, [100, 100, 100]);
    let (fitted, report) = snap_to_tile_grid(&img, VisionProvider::OpenAi, 2);

    assert_eq!(report.fitted_dims, (620, 620));
    assert_eq!(fitted.dimensions(), (620, 620));
    assert!(!report.is_snapped());
    assert_eq!(report.token_savings(), 0);
}

#[test]
fn test_visual_diff_identical_and_dimmed_background() {
    let img = create_solid_rgba(100, 80, [150, 150, 150, 255]);
    let (diff, stats) = visual_diff(&img, &img, false);

    assert_eq!(stats.mismatched_pixels, 0);
    assert!(stats.is_identical());
    assert_eq!(diff.dimensions(), (100, 80));

    // Background dimmed by 60% (retains 40% = 150 * 0.4 = 60)
    let p = diff.to_rgba8().get_pixel(10, 10).0;
    assert_eq!(p, [60, 60, 60, 255]);
}

#[test]
fn test_visual_diff_single_pixel_and_auto_crop() {
    let expected = create_solid_rgba(150, 150, [50, 50, 50, 255]);
    let mut act_buf = expected.to_rgba8();
    act_buf.put_pixel(50, 50, Rgba([255, 255, 255, 255]));
    let actual = DynamicImage::ImageRgba8(act_buf);

    let (diff, stats) = visual_diff(&expected, &actual, true);

    assert_eq!(stats.mismatched_pixels, 1);
    assert!(!stats.is_identical());
    let bbox = stats.bounding_box.expect("expected bbox");
    assert_eq!(bbox, BoundingBox::new(50, 50, 50, 50));

    // Cropped with 32px padding: [50 - 32, 50 + 32] = [18, 82] -> 65x65
    assert_eq!(diff.dimensions(), (65, 65));

    // Delta pixel at (32, 32) in cropped image should be magenta [255, 0, 128, 255]
    assert_eq!(diff.to_rgba8().get_pixel(32, 32).0, [255, 0, 128, 255]);
}

#[test]
fn test_visual_diff_different_dimensions_resilient() {
    let exp = create_solid_rgba(100, 50, [100, 100, 100, 255]);
    let act = create_solid_rgba(50, 100, [100, 100, 100, 255]);

    let (diff, stats) = visual_diff(&exp, &act, false);

    assert_eq!(diff.dimensions(), (100, 100));
    assert_eq!(stats.total_pixels, 10_000);
    assert!(stats.mismatched_pixels > 0);
}

#[test]
fn test_diff_stats_serde_roundtrip() {
    let stats = DiffStats {
        mismatched_pixels: 50,
        total_pixels: 2000,
        mismatch_percentage: 2.5,
        bounding_box: Some(BoundingBox::new(10, 15, 60, 65)),
    };

    let serialized = serde_json::to_string(&stats).unwrap();
    let deserialized: DiffStats = serde_json::from_str(&serialized).unwrap();

    assert_eq!(stats, deserialized);
}
