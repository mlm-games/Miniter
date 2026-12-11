use std::io::Cursor;
use std::sync::{Mutex, OnceLock};

const SEGMENT_SAMPLES: usize = 343_980;
const OVERLAP: usize = SEGMENT_SAMPLES / 4;
const STRIDE: usize = SEGMENT_SAMPLES - OVERLAP;
const VOCALS_INDEX: usize = 3;

struct Separator(Box<dyn Fn(&[f32; 2 * SEGMENT_SAMPLES]) -> Option<Vec<f32>> + Send + Sync>);

fn model_slot() -> &'static Mutex<Option<Separator>> {
    static SLOT: OnceLock<Mutex<Option<Separator>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub fn voice_model_ready() -> bool {
    model_slot().lock().is_ok_and(|slot| slot.is_some())
}

pub fn register_voice_model(bytes: Vec<u8>) -> bool {
    match build(bytes) {
        Ok(separator) => {
            if let Ok(mut slot) = model_slot().lock() {
                *slot = Some(separator);
            }
            true
        }
        Err(e) => {
            log::warn!("voice separation model rejected: {e}");
            false
        }
    }
}

fn build(bytes: Vec<u8>) -> Result<Separator, String> {
    use tract_onnx::prelude::{Framework, InferenceModelExt, Tensor};
    use tract_onnx::tract_core::plan::SimplePlan;
    let model = tract_onnx::onnx()
        .model_for_read(&mut Cursor::new(bytes))
        .map_err(|e| e.to_string())?;
    let model = model.into_optimized().map_err(|e| e.to_string())?;
    let plan = SimplePlan::new(model).map_err(|e| e.to_string())?;
    Ok(Separator(Box::new(move |input: &[f32; 2 * SEGMENT_SAMPLES]| {
        let tensor = Tensor::from_shape(&[1, 2, SEGMENT_SAMPLES], input).ok()?;
        let outputs = plan.run([tensor.into()].into_iter().collect()).ok()?;
        let out = outputs[0].cast_to::<f32>().ok()?;
        let view = out.view();
        let data = view.as_slice::<f32>().ok()?;
        let plane = 2 * SEGMENT_SAMPLES;
        data.get(VOCALS_INDEX * plane..(VOCALS_INDEX + 1) * plane)
            .map(<[f32]>::to_vec)
    })))
}

fn hann_window() -> Vec<f32> {
    (0..SEGMENT_SAMPLES)
        .map(|i| {
            let t = i as f32 / (SEGMENT_SAMPLES - 1) as f32;
            0.5 - 0.5 * (std::f32::consts::TAU * t).cos()
        })
        .collect()
}

fn resampled(input: &[f32], channels: usize, in_rate: u32, out_rate: u32) -> Vec<f32> {
    if in_rate == out_rate {
        return input.to_vec();
    }
    let frames = input.len() / channels;
    let out_frames = (frames as u64 * out_rate as u64 / in_rate as u64) as usize;
    let ratio = in_rate as f64 / out_rate as f64;
    let mut out = vec![0.0f32; out_frames * channels];
    for i in 0..out_frames {
        let src = i as f64 * ratio;
        let i0 = src.floor() as usize;
        let frac = (src - i0 as f64) as f32;
        let i1 = (i0 + 1).min(frames.saturating_sub(1));
        for c in 0..channels {
            let a = input.get(i0 * channels + c).copied().unwrap_or(0.0);
            let b = input.get(i1 * channels + c).copied().unwrap_or(a);
            out[i * channels + c] = a + (b - a) * frac;
        }
    }
    out
}

fn separate_stereo(left: &[f32], right: &[f32]) -> Option<(Vec<f32>, Vec<f32>)> {
    let guard = model_slot().lock().ok()?;
    let separator = guard.as_ref()?;
    let window = hann_window();
    let total = left.len().min(right.len());
    let mut out_l = vec![0.0f32; total];
    let mut out_r = vec![0.0f32; total];
    let mut weight = vec![0.0f32; total];
    let mut start = 0usize;
    loop {
        let end = (start + SEGMENT_SAMPLES).min(total);
        let mut chunk = [0.0f32; 2 * SEGMENT_SAMPLES];
        for i in start..end {
            chunk[i - start] = left[i];
            chunk[SEGMENT_SAMPLES + i - start] = right[i];
        }
        let vocals = (separator.0)(&chunk)?;
        for i in start..end {
            let w = window[i - start];
            out_l[i] += vocals[i - start] * w;
            out_r[i] += vocals[SEGMENT_SAMPLES + i - start] * w;
            weight[i] += w;
        }
        if end >= total {
            break;
        }
        start += STRIDE;
    }
    for (o, w) in out_l.iter_mut().zip(&weight) {
        if *w > 1e-8 {
            *o /= w;
        }
    }
    for (o, w) in out_r.iter_mut().zip(&weight) {
        if *w > 1e-8 {
            *o /= w;
        }
    }
    Some((out_l, out_r))
}

pub fn separate_vocals(samples: &[f32], channels: usize, sample_rate: u32) -> Option<Vec<f32>> {
    if !voice_model_ready() || channels == 0 {
        return None;
    }
    let input = resampled(samples, channels, sample_rate, 44_100);
    let frames = input.len() / channels;
    if frames == 0 {
        return Some(Vec::new());
    }
    let left: Vec<f32> = (0..frames).map(|i| input[i * channels]).collect();
    let right: Vec<f32> = if channels == 1 {
        left.clone()
    } else {
        (0..frames).map(|i| input[i * channels + 1]).collect()
    };
    let (vl, vr) = separate_stereo(&left, &right)?;
    let mut out = vec![0.0f32; frames * channels];
    for i in 0..frames {
        out[i * channels] = vl[i];
        if channels > 1 {
            out[i * channels + 1] = vr[i];
        }
        for c in 2..channels {
            out[i * channels + c] = input[i * channels + c];
        }
    }
    Some(resampled(&out, channels, 44_100, sample_rate))
}
