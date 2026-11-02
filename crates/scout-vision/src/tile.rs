//! Provider tile-grid snapping and multimodal token estimation.
//!
//! Eliminates multi-tile inflation (e.g., 513x513 requiring a 2x2 tile grid instead of 1x1)
//! by snapping dimensions down when within an 18% tolerance window above tile boundaries.

use image::{imageops::FilterType, DynamicImage, GenericImageView};
use serde::{Deserialize, Serialize};

/// Supported multimodal vision model providers with distinct tiling geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VisionProvider {
    OpenAi,
    Anthropic,
    Gemini,
}

impl VisionProvider {
    /// Nominal tile size in pixels for the provider.
    pub fn tile_size(&self) -> u32 {
        match self {
            VisionProvider::OpenAi => 512,
            VisionProvider::Anthropic => 512,
            VisionProvider::Gemini => 768,
        }
    }
}

/// Detailed reporting on tile snapping and token savings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TileFitReport {
    pub original_dims: (u32, u32),
    pub fitted_dims: (u32, u32),
    pub estimated_tokens_before: usize,
    pub estimated_tokens_after: usize,
}

impl TileFitReport {
    /// Token reduction achieved by snapping down.
    pub fn token_savings(&self) -> usize {
        self.estimated_tokens_before
            .saturating_sub(self.estimated_tokens_after)
    }

    /// Whether any dimension was modified.
    pub fn is_snapped(&self) -> bool {
        self.original_dims != self.fitted_dims
    }

    /// Percentage of vision tokens saved.
    pub fn savings_percentage(&self) -> f32 {
        if self.estimated_tokens_before == 0 {
            0.0
        } else {
            (self.token_savings() as f32 / self.estimated_tokens_before as f32) * 100.0
        }
    }
}

/// Computes estimated tokens for an image based on dimensions and provider tile rules.
pub fn estimate_vision_tokens(w: u32, h: u32, provider: VisionProvider) -> usize {
    if w == 0 || h == 0 {
        return 0;
    }
    match provider {
        VisionProvider::OpenAi => {
            let tiles_x = w.div_ceil(512);
            let tiles_y = h.div_ceil(512);
            85 + (tiles_x * tiles_y * 170) as usize
        }
        VisionProvider::Anthropic => ((w as usize * h as usize) / 750).max(85),
        VisionProvider::Gemini => {
            let tiles_x = w.div_ceil(768);
            let tiles_y = h.div_ceil(768);
            (tiles_x * tiles_y * 258) as usize
        }
    }
}

/// Snaps image dimensions down to provider tile multiples when within an 18% tolerance window.
/// Preserves aspect ratio and prevents multi-tile token inflation.
pub fn snap_to_tile_grid(
    img: &DynamicImage,
    provider: VisionProvider,
    max_tiles: usize,
) -> (DynamicImage, TileFitReport) {
    let (w, h) = img.dimensions();
    if w == 0 || h == 0 {
        return (
            img.clone(),
            TileFitReport {
                original_dims: (w, h),
                fitted_dims: (w, h),
                estimated_tokens_before: 0,
                estimated_tokens_after: 0,
            },
        );
    }

    let tile_size = provider.tile_size();
    let est_before = estimate_vision_tokens(w, h, provider);

    let max_tiles_u32 = (max_tiles as u32).max(1);
    let target_max_dim = tile_size * max_tiles_u32;
    let scale = (target_max_dim as f64 / w.max(h) as f64).min(1.0);
    let mut new_w = ((w as f64 * scale).round() as u32).max(1);
    let mut new_h = ((h as f64 * scale).round() as u32).max(1);

    // Snap horizontal dimension within 18% above tile boundary
    let rem_w = new_w % tile_size;
    if new_w > tile_size && rem_w > 0 && (rem_w as f32 / tile_size as f32) < 0.18 {
        let snap_scale = (new_w - rem_w) as f64 / new_w as f64;
        new_w -= rem_w;
        new_h = ((new_h as f64 * snap_scale).round() as u32).max(1);
    }

    // Snap vertical dimension within 18% above tile boundary
    let rem_h = new_h % tile_size;
    if new_h > tile_size && rem_h > 0 && (rem_h as f32 / tile_size as f32) < 0.18 {
        let snap_scale = (new_h - rem_h) as f64 / new_h as f64;
        new_h -= rem_h;
        new_w = ((new_w as f64 * snap_scale).round() as u32).max(1);
    }

    let fitted = if (new_w, new_h) != (w, h) {
        img.resize_exact(new_w, new_h, FilterType::Lanczos3)
    } else {
        img.clone()
    };

    let est_after = estimate_vision_tokens(new_w, new_h, provider);
    (
        fitted,
        TileFitReport {
            original_dims: (w, h),
            fitted_dims: (new_w, new_h),
            estimated_tokens_before: est_before,
            estimated_tokens_after: est_after,
        },
    )
}

/// Convenience alias matching deep analysis document nomenclature.
pub fn snap_to_provider_grid(
    img: &DynamicImage,
    provider: VisionProvider,
    max_tiles: u32,
) -> (DynamicImage, TileFitReport) {
    snap_to_tile_grid(img, provider, max_tiles as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{DynamicImage, RgbImage};

    #[test]
    fn test_513px_trap_openai() {
        let img = DynamicImage::ImageRgb8(RgbImage::new(513, 513));
        let (fitted, report) = snap_to_tile_grid(&img, VisionProvider::OpenAi, 2);

        assert_eq!(report.original_dims, (513, 513));
        assert_eq!(report.fitted_dims, (512, 512));
        assert_eq!(fitted.dimensions(), (512, 512));

        assert_eq!(report.estimated_tokens_before, 765);
        assert_eq!(report.estimated_tokens_after, 255);
        assert_eq!(report.token_savings(), 510);
        assert!(report.is_snapped());
    }

    #[test]
    fn test_beyond_18_percent_tolerance_not_snapped() {
        // 620 % 512 = 108; 108 / 512 = 0.211 > 0.18 -> no snapping
        let img = DynamicImage::ImageRgb8(RgbImage::new(620, 620));
        let (fitted, report) = snap_to_tile_grid(&img, VisionProvider::OpenAi, 2);

        assert_eq!(report.fitted_dims, (620, 620));
        assert_eq!(fitted.dimensions(), (620, 620));
        assert_eq!(report.estimated_tokens_before, 765);
        assert_eq!(report.estimated_tokens_after, 765);
        assert_eq!(report.token_savings(), 0);
        assert!(!report.is_snapped());
    }

    #[test]
    fn test_gemini_tile_snapping() {
        let img = DynamicImage::ImageRgb8(RgbImage::new(770, 770));
        let (fitted, report) = snap_to_tile_grid(&img, VisionProvider::Gemini, 2);

        assert_eq!(report.fitted_dims, (768, 768));
        assert_eq!(fitted.dimensions(), (768, 768));
        assert_eq!(report.estimated_tokens_before, 1032);
        assert_eq!(report.estimated_tokens_after, 258);
        assert_eq!(report.token_savings(), 774);
    }

    #[test]
    fn test_anthropic_token_estimation() {
        assert_eq!(
            estimate_vision_tokens(1000, 750, VisionProvider::Anthropic),
            1000
        );
        assert_eq!(
            estimate_vision_tokens(50, 50, VisionProvider::Anthropic),
            85
        );
    }
}
