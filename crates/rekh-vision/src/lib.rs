//! `scout-vision` — Visual media intelligence and regression engine.
//!
//! Provides deterministic visual diffing, 64-bit perceptual hashing (dHash),
//! animation keyframe extraction, filmstrip collages, and vision provider tile-grid snapping.

pub mod diff;
pub mod gif;
pub mod tile;

pub use diff::{
    visual_diff, visual_diff_with_options, BoundingBox, DiffOptions, DiffStats,
    DEFAULT_CROP_PADDING, DEFAULT_DELTA_COLOR, DEFAULT_DIFF_THRESHOLD, DEFAULT_DIM_FACTOR,
};
pub use gif::{
    compute_dhash, compute_frame_delta, create_filmstrip, decode_frames, decode_frames_from_bytes,
    dhash, extract_keyframes, extract_keyframes_with_threshold, hamming_distance,
};
pub use tile::{
    estimate_vision_tokens, snap_to_provider_grid, snap_to_tile_grid, TileFitReport, VisionProvider,
};
