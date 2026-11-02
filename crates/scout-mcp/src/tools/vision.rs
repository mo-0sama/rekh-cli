//! `rekh_vision` tool: JSON schema and handler.

use crate::*;

pub(crate) fn schema() -> Value {
    json!({
        "name": "rekh_vision",
        "description": "Perceptual visual intelligence: dHash fingerprinting, keyframe extraction, filmstrip generation, tile-grid snapping, and visual diffing.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "action": { "type": "string", "enum": ["dhash", "keyframes", "filmstrip", "snap", "diff"] },
                "path": { "type": "string", "description": "Primary image/media path" },
                "second_path": { "type": "string", "description": "Secondary image path (for diff)" },
                "provider": { "type": "string", "enum": ["openai", "anthropic", "gemini"], "default": "openai" },
                "max_frames": { "type": "integer", "default": 6 },
                "crop_delta": { "type": "boolean", "default": true },
                "output": { "type": "string", "description": "Output PNG path for filmstrip / diff images" }
            },
            "required": ["action", "path"]
        }
    })
}

impl McpServer {
    pub(crate) fn tool_vision(&self, args: &Value) -> Result<(String, Value)> {
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing action"))?;
        let path_str = args
            .get("path")
            .and_then(Value::as_str)
            .ok_or_else(|| anyhow!("missing path"))?;
        let full_path = self.root.join(path_str);

        match action {
            "dhash" => {
                let img = image::open(&full_path)?;
                let hash = scout_vision::compute_dhash(&img);
                let summary = format!(
                    "### 64-bit dHash\n- Image: {}\n- Hash: `0x{:016x}`",
                    path_str, hash
                );
                Ok((
                    summary,
                    json!({ "dhash": format!("0x{:016x}", hash), "dhash_u64": hash }),
                ))
            }
            "snap" => {
                let img = image::open(&full_path)?;
                let prov_str = args
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("openai");
                let provider = match prov_str {
                    "anthropic" => scout_vision::VisionProvider::Anthropic,
                    "gemini" => scout_vision::VisionProvider::Gemini,
                    _ => scout_vision::VisionProvider::OpenAi,
                };
                let (_fitted, report) = scout_vision::snap_to_provider_grid(&img, provider, 2);
                let summary = format!(
                    "### Vision Tile Snapping ({})\n- Original: {}x{}\n- Fitted: {}x{}\n- Tokens Before: {}\n- Tokens After: {}\n- Savings: {:.1}%",
                    prov_str,
                    report.original_dims.0, report.original_dims.1,
                    report.fitted_dims.0, report.fitted_dims.1,
                    report.estimated_tokens_before, report.estimated_tokens_after,
                    if report.estimated_tokens_before > 0 {
                        100.0 * (1.0 - (report.estimated_tokens_after as f64 / report.estimated_tokens_before as f64))
                    } else {
                        0.0
                    }
                );
                Ok((summary, serde_json::to_value(&report)?))
            }
            "diff" => {
                let second_path_str = args
                    .get("second_path")
                    .and_then(Value::as_str)
                    .ok_or_else(|| anyhow!("missing second_path for diff"))?;
                let second_full = self.root.join(second_path_str);
                let expected = image::open(&full_path)?;
                let actual = image::open(&second_full)?;
                let crop = args
                    .get("crop_delta")
                    .and_then(Value::as_bool)
                    .unwrap_or(true);
                let (diff_img, stats) = scout_vision::visual_diff(&expected, &actual, crop);
                let written = match args.get("output").and_then(Value::as_str) {
                    Some(out) => {
                        diff_img.save(self.root.join(out))?;
                        format!("\n- Diff image: {out}")
                    }
                    None => String::new(),
                };
                let summary = format!(
                    "### Visual Regression Diff\n- Image A: {}\n- Image B: {}\n- Mismatched pixels: {}\n- Mismatch %: {:.2}%\n- Bounding box: {:?}{}",
                    path_str, second_path_str, stats.mismatched_pixels, stats.mismatch_percentage, stats.bounding_box, written
                );
                Ok((summary, serde_json::to_value(&stats)?))
            }
            "keyframes" | "filmstrip" => {
                let frames = scout_vision::decode_frames(&full_path)?;
                let max_frames =
                    args.get("max_frames").and_then(|v| v.as_u64()).unwrap_or(6) as usize;
                let kfs = scout_vision::extract_keyframes(&frames, max_frames);
                if action == "filmstrip" {
                    let sheet = scout_vision::create_filmstrip(&kfs);
                    let out = args
                        .get("output")
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("{path_str}.filmstrip.png"));
                    sheet.save(self.root.join(&out))?;
                    let summary = format!(
                        "### Filmstrip\n- Source: {path_str} ({} frames decoded)\n- Keyframes: {}\n- Written: {out}",
                        frames.len(),
                        kfs.len()
                    );
                    return Ok((
                        summary,
                        json!({ "frames": frames.len(), "extracted_count": kfs.len(), "output": out }),
                    ));
                }
                let summary = format!(
                    "### Keyframes Extraction\n- Source: {}\n- Frames decoded: {}\n- Extracted keyframes: {}",
                    path_str,
                    frames.len(),
                    kfs.len()
                );
                Ok((
                    summary,
                    json!({ "frames": frames.len(), "extracted_count": kfs.len() }),
                ))
            }
            other => Err(anyhow!("unsupported vision action: '{other}'")),
        }
    }
}
