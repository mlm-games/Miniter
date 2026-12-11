use std::io::Cursor;
use std::sync::{Mutex, OnceLock};

const SIZE: usize = 320;
const MEAN: [f32; 3] = [0.485, 0.456, 0.406];
const STD: [f32; 3] = [0.229, 0.224, 0.225];

struct Segmenter(Box<dyn Fn(&[f32]) -> Option<Vec<f32>> + Send + Sync>);

fn model_slot() -> &'static Mutex<Option<Segmenter>> {
    static SLOT: OnceLock<Mutex<Option<Segmenter>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

struct MaskCache {
    hash: u64,
    width: usize,
    height: usize,
    mask: Vec<f32>,
}

fn mask_cache() -> &'static Mutex<Option<MaskCache>> {
    static CACHE: OnceLock<Mutex<Option<MaskCache>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub fn subject_model_ready() -> bool {
    model_slot().lock().is_ok_and(|slot| slot.is_some())
}

pub fn register_subject_model(bytes: Vec<u8>) -> bool {
    match build(bytes) {
        Ok(segmenter) => {
            if let Ok(mut slot) = model_slot().lock() {
                *slot = Some(segmenter);
            }
            if let Ok(mut cache) = mask_cache().lock() {
                *cache = None;
            }
            true
        }
        Err(e) => {
            log::warn!("subject segmentation model rejected: {e}");
            false
        }
    }
}

fn build(bytes: Vec<u8>) -> Result<Segmenter, String> {
    use tract_onnx::prelude::{Framework, InferenceModelExt, Tensor};
    use tract_onnx::tract_core::plan::SimplePlan;
    let model = tract_onnx::onnx()
        .model_for_read(&mut Cursor::new(bytes))
        .map_err(|e| e.to_string())?;
    let model = model.into_optimized().map_err(|e| e.to_string())?;
    let plan = SimplePlan::new(model).map_err(|e| e.to_string())?;
    Ok(Segmenter(Box::new(move |input: &[f32]| {
        let tensor = Tensor::from_shape(&[1, 3, SIZE, SIZE], input).ok()?;
        let outputs = plan.run([tensor.into()].into_iter().collect()).ok()?;
        let out = outputs[0].cast_to::<f32>().ok()?;
        Some(out.to_plain_array_view::<f32>().ok()?.iter().copied().collect())
    })))
}

fn frame_hash(buf: &[u8], width: usize, height: usize) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut mix = |v: u64| {
        hash ^= v;
        hash = hash.wrapping_mul(0x100_0000_01b3);
    };
    mix(width as u64);
    mix(height as u64);
    let pixels = width.saturating_mul(height);
    let step = (pixels / 65_536).max(1);
    let mut i = 0usize;
    while i < pixels {
        if let Some(px) = buf.get(i * 4..i * 4 + 4) {
            mix(u32::from_le_bytes([px[0], px[1], px[2], px[3]]) as u64);
        }
        i += step;
    }
    hash
}

fn bilinear_rgba(buf: &[u8], width: usize, height: usize, fx: f32, fy: f32) -> [f32; 4] {
    let x0 = fx.floor() as i64;
    let y0 = fy.floor() as i64;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let mut out = [0.0f32; 4];
    for (dx, dy, weight) in [(0i64, 0i64, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
        let x = (x0 + dx).clamp(0, width as i64 - 1) as usize;
        let y = (y0 + dy).clamp(0, height as i64 - 1) as usize;
        let idx = (y * width + x) * 4;
        if let Some(px) = buf.get(idx..idx + 4) {
            for c in 0..4 {
                out[c] += px[c] as f32 * weight;
            }
        }
    }
    out
}

fn bilinear_f32(src: &[f32], width: usize, height: usize, fx: f32, fy: f32) -> f32 {
    let x0 = fx.floor() as i64;
    let y0 = fy.floor() as i64;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let mut out = 0.0f32;
    for (dx, dy, weight) in [(0i64, 0i64, (1.0 - tx) * (1.0 - ty)), (1, 0, tx * (1.0 - ty)), (0, 1, (1.0 - tx) * ty), (1, 1, tx * ty)] {
        let x = (x0 + dx).clamp(0, width as i64 - 1) as usize;
        let y = (y0 + dy).clamp(0, height as i64 - 1) as usize;
        out += src[y * width + x] * weight;
    }
    out
}

pub fn subject_mask(buf: &[u8], width: usize, height: usize) -> Option<Vec<f32>> {
    if width == 0 || height == 0 || buf.len() < width.saturating_mul(height).saturating_mul(4) {
        return None;
    }
    let hash = frame_hash(buf, width, height);
    {
        let cache = mask_cache().lock().ok()?;
        if let Some(entry) = cache.as_ref()
            && entry.hash == hash
            && entry.width == width
            && entry.height == height
        {
            return Some(entry.mask.clone());
        }
    }
    let segmenter = model_slot().lock().ok()?;
    let run = segmenter.as_ref()?.0.as_ref();

    let mut input = vec![0.0f32; 3 * SIZE * SIZE];
    for y in 0..SIZE {
        let fy = (y as f32 + 0.5) * height as f32 / SIZE as f32 - 0.5;
        for x in 0..SIZE {
            let fx = (x as f32 + 0.5) * width as f32 / SIZE as f32 - 0.5;
            let px = bilinear_rgba(buf, width, height, fx, fy);
            for c in 0..3 {
                input[c * SIZE * SIZE + y * SIZE + x] = (px[c] / 255.0 - MEAN[c]) / STD[c];
            }
        }
    }
    let saliency = run(&input)?;
    if saliency.len() != SIZE * SIZE {
        return None;
    }
    let lo = saliency.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = saliency.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let range = hi - lo;
    let normalized: Vec<f32> = if range > 0.0 {
        saliency.iter().map(|v| ((v - lo) / range).clamp(0.0, 1.0)).collect()
    } else {
        vec![0.0; SIZE * SIZE]
    };
    let mut mask = vec![0.0f32; width * height];
    for y in 0..height {
        let fy = (y as f32 + 0.5) * SIZE as f32 / height as f32 - 0.5;
        for x in 0..width {
            let fx = (x as f32 + 0.5) * SIZE as f32 / width as f32 - 0.5;
            mask[y * width + x] = bilinear_f32(&normalized, SIZE, SIZE, fx, fy).clamp(0.0, 1.0);
        }
    }
    if let Ok(mut cache) = mask_cache().lock() {
        *cache = Some(MaskCache {
            hash,
            width,
            height,
            mask: mask.clone(),
        });
    }
    Some(mask)
}

fn box_blur_f32(src: &[f32], width: usize, height: usize, radius: usize) -> Vec<f32> {
    if radius == 0 || width == 0 || height == 0 {
        return src.to_vec();
    }
    let pass = |input: &[f32], horizontal: bool| -> Vec<f32> {
        let mut out = vec![0.0f32; input.len()];
        let outer = if horizontal { height } else { width };
        let inner = if horizontal { width } else { height };
        let mut prefix = vec![0.0f32; inner + 1];
        for o in 0..outer {
            prefix[0] = 0.0;
            for i in 0..inner {
                let v = if horizontal {
                    input[o * width + i]
                } else {
                    input[i * width + o]
                };
                prefix[i + 1] = prefix[i] + v;
            }
            for i in 0..inner {
                let lo = i.saturating_sub(radius);
                let hi = (i + radius + 1).min(inner);
                let mean = (prefix[hi] - prefix[lo]) / (hi - lo) as f32;
                if horizontal {
                    out[o * width + i] = mean;
                } else {
                    out[i * width + o] = mean;
                }
            }
        }
        out
    };
    pass(&pass(src, true), false)
}

pub fn apply_subject_background_blur(
    buf: &mut [u8],
    width: usize,
    height: usize,
    radius: f32,
    feather: f32,
) {
    let Some(mut mask) = subject_mask(buf, width, height) else {
        return;
    };
    let feather_px = (feather.clamp(0.0, 1.0) * 24.0).round() as usize;
    if feather_px > 0 {
        mask = box_blur_f32(&mask, width, height, feather_px);
    }
    let mut blurred = buf.to_vec();
    crate::filters::blur_gaussian_rgba(&mut blurred, width, height, radius.max(0.0));
    for (i, px) in buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if i >= mask.len() || blurred.len() < (i + 1) * 4 {
            break;
        }
        let m = mask[i].clamp(0.0, 1.0);
        if m >= 1.0 {
            continue;
        }
        let bg = &blurred[i * 4..i * 4 + 4];
        for c in 0..3 {
            px[c] = (px[c] as f32 * m + bg[c] as f32 * (1.0 - m))
                .round()
                .clamp(0.0, 255.0) as u8;
        }
    }
}

fn cutout_with_mask(buf: &mut [u8], mask: &[f32]) {
    for (i, px) in buf.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        if i >= mask.len() {
            break;
        }
        px[3] = (mask[i].clamp(0.0, 1.0) * 255.0).round() as u8;
    }
}

pub fn apply_subject_cutout(buf: &mut [u8], width: usize, height: usize, feather: f32) {
    let Some(mut mask) = subject_mask(buf, width, height) else {
        return;
    };
    let feather_px = (feather.clamp(0.0, 1.0) * 24.0).round() as usize;
    if feather_px > 0 {
        mask = box_blur_f32(&mask, width, height, feather_px);
    }
    cutout_with_mask(buf, &mask);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cutout_with_mask_sets_alpha_from_mask() {
        let mut buf = vec![200u8, 100, 50, 255, 10, 20, 30, 255, 90, 80, 70, 255];
        cutout_with_mask(&mut buf, &[1.0, 0.0, 0.5]);
        assert_eq!(buf[3], 255);
        assert_eq!(buf[7], 0);
        assert_eq!(buf[11], 128);
        assert_eq!(&buf[0..3], &[200, 100, 50]);
    }

    #[test]
    fn subject_mask_finds_centered_subject() {
        let model_path = std::env::var("SUBJECT_SEGMENT_MODEL")
            .unwrap_or_else(|_| "/tmp/opencode/u2netp.onnx".to_string());
        let image_path = std::env::var("SUBJECT_TEST_IMAGE")
            .unwrap_or_else(|_| "/tmp/opencode/subject-test.jpg".to_string());
        if !std::path::Path::new(&model_path).exists()
            || !std::path::Path::new(&image_path).exists()
        {
            eprintln!("skipping: set SUBJECT_SEGMENT_MODEL and SUBJECT_TEST_IMAGE");
            return;
        }
        let bytes = std::fs::read(&model_path).unwrap();
        assert!(register_subject_model(bytes), "model must load");
        let img = image::open(&image_path).unwrap().to_rgba8();
        let (w, h) = (img.width() as usize, img.height() as usize);
        let mut buf = img.into_raw();
        let mask = subject_mask(&buf, w, h).expect("mask");
        let center = mask[(h * 35 / 100) * w + w / 2];
        let corner = mask[(h * 3 / 100) * w + w * 3 / 100];
        eprintln!("subject mask center={center:.3} corner={corner:.3}");
        assert!(center > 0.6, "center should be subject, got {center}");
        assert!(corner < 0.4, "corner should be background, got {corner}");
        apply_subject_background_blur(&mut buf, w, h, 18.0, 0.35);
        let _ = image::save_buffer(
            "/tmp/opencode/subject-blur-out.png",
            &buf,
            w as u32,
            h as u32,
            image::ColorType::Rgba8,
        );
    }
}
