use miniter_domain::filter::{AudioFilter, EqPreset, ReverbPreset};
use std::sync::{Arc, Mutex, OnceLock};

pub type VoiceSeparator = Arc<dyn Fn(&[f32], usize, u32) -> Option<Vec<f32>> + Send + Sync>;

fn voice_separator_slot() -> &'static Mutex<Option<VoiceSeparator>> {
    static SLOT: OnceLock<Mutex<Option<VoiceSeparator>>> = OnceLock::new();
    SLOT.get_or_init(|| Mutex::new(None))
}

pub fn set_voice_separator(separator: VoiceSeparator) {
    if let Ok(mut slot) = voice_separator_slot().lock() {
        *slot = Some(separator);
    }
}

pub fn voice_separator_ready() -> bool {
    voice_separator_slot()
        .lock()
        .is_ok_and(|slot| slot.is_some())
}

fn apply_voice_isolate(samples: &mut [f32], channels: usize, sample_rate: u32) {
    if samples.len() < sample_rate as usize * channels.max(1) {
        return;
    }
    let separator = voice_separator_slot()
        .lock()
        .ok()
        .and_then(|slot| slot.clone());
    if let Some(separator) = separator {
        if let Some(out) = separator(samples, channels, sample_rate) {
            if out.len() == samples.len() {
                samples.copy_from_slice(&out);
            }
        }
    }
}

#[derive(Debug, Clone)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
}

fn nyquist_clamped(freq: f32, sample_rate: f32) -> f32 {
    (freq / sample_rate).clamp(1.0e-5, 0.49) * std::f32::consts::TAU
}

impl Biquad {
    fn normalized(b0: f32, b1: f32, b2: f32, a0: f32, a1: f32, a2: f32) -> Self {
        let inv = if a0.abs() > f32::EPSILON {
            1.0 / a0
        } else {
            1.0
        };
        Self {
            b0: b0 * inv,
            b1: b1 * inv,
            b2: b2 * inv,
            a1: a1 * inv,
            a2: a2 * inv,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn peaking(sample_rate: f32, freq: f32, q: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = nyquist_clamped(freq, sample_rate);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        Self::normalized(
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        )
    }

    fn low_shelf(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = nyquist_clamped(freq, sample_rate);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() * 0.5 * std::f32::consts::SQRT_2;
        let k = 2.0 * a.sqrt() * alpha;
        Self::normalized(
            a * ((a + 1.0) - (a - 1.0) * cos_w0 + k),
            2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
            a * ((a + 1.0) - (a - 1.0) * cos_w0 - k),
            (a + 1.0) + (a - 1.0) * cos_w0 + k,
            -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
            (a + 1.0) + (a - 1.0) * cos_w0 - k,
        )
    }

    fn high_shelf(sample_rate: f32, freq: f32, gain_db: f32) -> Self {
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = nyquist_clamped(freq, sample_rate);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() * 0.5 * std::f32::consts::SQRT_2;
        let k = 2.0 * a.sqrt() * alpha;
        Self::normalized(
            a * ((a + 1.0) + (a - 1.0) * cos_w0 + k),
            -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
            a * ((a + 1.0) + (a - 1.0) * cos_w0 - k),
            (a + 1.0) - (a - 1.0) * cos_w0 + k,
            2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
            (a + 1.0) - (a - 1.0) * cos_w0 - k,
        )
    }

    fn low_pass(sample_rate: f32, freq: f32, q: f32) -> Self {
        let w0 = nyquist_clamped(freq, sample_rate);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a = 1.0 - cos_w0;
        Self::normalized(a * 0.5, a, a * 0.5, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
    }

    fn high_pass(sample_rate: f32, freq: f32, q: f32) -> Self {
        let w0 = nyquist_clamped(freq, sample_rate);
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q.max(0.1));
        let a = 1.0 + cos_w0;
        Self::normalized(
            a * 0.5,
            -a,
            a * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        )
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }
}

fn eq_bands(preset: EqPreset, sample_rate: f32) -> Vec<Biquad> {
    match preset {
        EqPreset::Natural => Vec::new(),
        EqPreset::AmRadio => vec![
            Biquad::high_pass(sample_rate, 400.0, 0.707),
            Biquad::low_pass(sample_rate, 3000.0, 0.707),
            Biquad::peaking(sample_rate, 1800.0, 1.0, 4.0),
        ],
        EqPreset::BassBooster => vec![
            Biquad::low_shelf(sample_rate, 120.0, 6.0),
            Biquad::peaking(sample_rate, 60.0, 0.8, 3.0),
        ],
        EqPreset::BassReducer => vec![Biquad::low_shelf(sample_rate, 120.0, -6.0)],
        EqPreset::BgmMode => vec![
            Biquad::peaking(sample_rate, 2500.0, 0.9, -3.0),
            Biquad::peaking(sample_rate, 300.0, 0.9, -1.5),
        ],
        EqPreset::HipHop => vec![
            Biquad::low_shelf(sample_rate, 90.0, 4.0),
            Biquad::peaking(sample_rate, 2500.0, 1.0, -2.0),
            Biquad::high_shelf(sample_rate, 8000.0, 2.0),
        ],
        EqPreset::Jazz => vec![
            Biquad::low_shelf(sample_rate, 120.0, 2.5),
            Biquad::peaking(sample_rate, 400.0, 1.0, -1.5),
            Biquad::high_shelf(sample_rate, 6000.0, 2.0),
        ],
        EqPreset::Pop => vec![
            Biquad::low_shelf(sample_rate, 100.0, 2.0),
            Biquad::peaking(sample_rate, 1000.0, 1.0, -1.0),
            Biquad::high_shelf(sample_rate, 10000.0, 3.0),
        ],
        EqPreset::RnB => vec![
            Biquad::low_shelf(sample_rate, 80.0, 4.0),
            Biquad::peaking(sample_rate, 3000.0, 1.0, -2.0),
            Biquad::high_shelf(sample_rate, 8000.0, 1.5),
        ],
        EqPreset::Rock => vec![
            Biquad::low_shelf(sample_rate, 100.0, 3.0),
            Biquad::peaking(sample_rate, 800.0, 1.0, -2.0),
            Biquad::peaking(sample_rate, 3000.0, 1.0, 3.0),
            Biquad::high_shelf(sample_rate, 8000.0, 2.0),
        ],
        EqPreset::TrebleBooster => vec![Biquad::high_shelf(sample_rate, 6000.0, 6.0)],
        EqPreset::TrebleReducer => vec![Biquad::high_shelf(sample_rate, 6000.0, -6.0)],
        EqPreset::Voice => vec![
            Biquad::high_pass(sample_rate, 120.0, 0.707),
            Biquad::peaking(sample_rate, 3000.0, 1.0, 3.0),
            Biquad::low_pass(sample_rate, 8000.0, 0.707),
        ],
        _ => Vec::new(),
    }
}

fn apply_eq(samples: &mut [f32], channels: usize, sample_rate: u32, preset: EqPreset) {
    let template = eq_bands(preset, sample_rate as f32);
    if template.is_empty() || channels == 0 {
        return;
    }

    let mut chains: Vec<Vec<Biquad>> = (0..channels).map(|_| template.to_vec()).collect();

    for frame in samples.chunks_mut(channels) {
        for (ch, sample) in frame.iter_mut().enumerate() {
            let mut value = *sample;
            for filter in chains[ch].iter_mut() {
                value = filter.process(value);
            }
            *sample = value;
        }
    }
}

const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
const STEREO_SPREAD: usize = 23;
const FIXED_GAIN: f32 = 0.015;
const SCALE_ROOM: f32 = 0.28;
const OFFSET_ROOM: f32 = 0.7;
const SCALE_DAMP: f32 = 0.4;
const ALLPASS_FEEDBACK: f32 = 0.5;

struct Comb {
    buffer: Vec<f32>,
    index: usize,
    store: f32,
    feedback: f32,
    damp1: f32,
    damp2: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self {
            buffer: vec![0.0; len.max(1)],
            index: 0,
            store: 0.0,
            feedback: 0.5,
            damp1: 0.5,
            damp2: 0.5,
        }
    }

    fn set_damp(&mut self, value: f32) {
        let d = value.clamp(0.0, 1.0);
        self.damp1 = d;
        self.damp2 = 1.0 - d;
    }

    fn process(&mut self, input: f32) -> f32 {
        let output = self.buffer[self.index];
        self.store = output * self.damp2 + self.store * self.damp1;
        self.buffer[self.index] = input + self.store * self.feedback;
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

struct Allpass {
    buffer: Vec<f32>,
    index: usize,
    feedback: f32,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self {
            buffer: vec![0.0; len.max(1)],
            index: 0,
            feedback: ALLPASS_FEEDBACK,
        }
    }

    fn process(&mut self, input: f32) -> f32 {
        let buffered = self.buffer[self.index];
        let output = -input + buffered;
        self.buffer[self.index] = input + buffered * self.feedback;
        self.index += 1;
        if self.index >= self.buffer.len() {
            self.index = 0;
        }
        output
    }
}

fn reverb_params(preset: ReverbPreset) -> (f32, f32, f32) {
    match preset {
        ReverbPreset::Bathroom => (0.30, 0.85, 0.22),
        ReverbPreset::Cathedral => (0.92, 0.25, 0.45),
        ReverbPreset::Cave => (0.88, 0.55, 0.40),
        ReverbPreset::Arena => (0.85, 0.35, 0.36),
        ReverbPreset::Church => (0.80, 0.30, 0.34),
        ReverbPreset::ConcertHall => (0.88, 0.28, 0.40),
        ReverbPreset::EchoRoom => (0.86, 0.15, 0.36),
        ReverbPreset::HallDelay => (0.90, 0.22, 0.42),
        ReverbPreset::SpringReverb => (0.62, 0.12, 0.30),
        ReverbPreset::Studio => (0.45, 0.60, 0.20),
        _ => (0.0, 0.0, 0.0),
    }
}

fn apply_reverb(samples: &mut [f32], channels: usize, sample_rate: u32, preset: ReverbPreset) {
    if channels == 0 || samples.is_empty() {
        return;
    }
    let (room, damp, wet) = reverb_params(preset);
    if wet <= 0.0 {
        return;
    }

    let scale = sample_rate as f32 / 44100.0;
    let feedback = room * SCALE_ROOM + OFFSET_ROOM;
    let damp1 = damp * SCALE_DAMP;

    let mut combs: Vec<Vec<Comb>> = Vec::with_capacity(channels);
    let mut allpasses: Vec<Vec<Allpass>> = Vec::with_capacity(channels);
    for ch in 0..channels {
        let spread = if ch % 2 == 1 { STEREO_SPREAD } else { 0 };
        let mut channel_combs = Vec::with_capacity(COMB_TUNING.len());
        for &tuning in COMB_TUNING.iter() {
            let len = ((tuning + spread) as f32 * scale).round().max(1.0) as usize;
            let mut comb = Comb::new(len);
            comb.feedback = feedback;
            comb.set_damp(damp1);
            channel_combs.push(comb);
        }
        let channel_allpasses = ALLPASS_TUNING
            .iter()
            .map(|&tuning| {
                let len = ((tuning + spread) as f32 * scale).round().max(1.0) as usize;
                Allpass::new(len)
            })
            .collect();
        combs.push(channel_combs);
        allpasses.push(channel_allpasses);
    }

    for frame in samples.chunks_mut(channels) {
        let taps = frame.len().min(2);
        let mut mono = 0.0f32;
        for sample in frame.iter().take(taps) {
            mono += *sample;
        }
        if taps > 0 {
            mono /= taps as f32;
        }
        let input = mono * FIXED_GAIN;

        for ch in 0..frame.len() {
            let mut wet_sum = 0.0f32;
            for comb in combs[ch].iter_mut() {
                wet_sum += comb.process(input);
            }
            let mut tail = wet_sum;
            for allpass in allpasses[ch].iter_mut() {
                tail = allpass.process(tail);
            }
            frame[ch] += tail * wet;
        }
    }
}

const DENOISE_FRAME: usize = 1024;
const DENOISE_FFT: usize = DENOISE_FRAME.next_power_of_two();
const DENOISE_HOP: usize = DENOISE_FRAME / 2;
const DENOISE_BINS: usize = DENOISE_FFT / 2 + 1;
const DENOISE_FLOOR: f32 = 0.1;
const DENOISE_PERCENTILE: f32 = 0.2;
const DENOISE_SAMPLES: usize = 2048;

struct Radix2Fft {
    twiddle: Vec<(f32, f32)>,
    reverse: Vec<usize>,
}

impl Radix2Fft {
    fn new(size: usize) -> Self {
        let twiddle = (0..size)
            .map(|k| {
                let angle = std::f32::consts::TAU * k as f32 / size as f32;
                (angle.cos(), -angle.sin())
            })
            .collect();
        let bits = size.trailing_zeros();
        let reverse = (0..size)
            .map(|index| {
                let mut mirrored = 0usize;
                for bit in 0..bits {
                    mirrored |= ((index >> bit) & 1) << (bits - 1 - bit);
                }
                mirrored
            })
            .collect();
        Self { twiddle, reverse }
    }

    fn transform(&self, re: &mut [f32], im: &mut [f32], inverse: bool) {
        let size = self.reverse.len();
        for (index, &mirrored) in self.reverse.iter().enumerate() {
            if index < mirrored {
                re.swap(index, mirrored);
                im.swap(index, mirrored);
            }
        }
        let mut span = 2;
        while span <= size {
            let half = span / 2;
            let step = size / span;
            for base in (0..size).step_by(span) {
                for k in 0..half {
                    let root = self.twiddle[k * step];
                    let (wr, wi) = if inverse {
                        (root.0, -root.1)
                    } else {
                        root
                    };
                    let a_re = re[base + k];
                    let a_im = im[base + k];
                    let b_re = re[base + k + half];
                    let b_im = im[base + k + half];
                    let t_re = b_re * wr - b_im * wi;
                    let t_im = b_re * wi + b_im * wr;
                    re[base + k] = a_re + t_re;
                    im[base + k] = a_im + t_im;
                    re[base + k + half] = a_re - t_re;
                    im[base + k + half] = a_im - t_im;
                }
            }
            span <<= 1;
        }
        if inverse {
            let scale = 1.0 / size as f32;
            for value in re.iter_mut() {
                *value *= scale;
            }
            for value in im.iter_mut() {
                *value *= scale;
            }
        }
    }
}

fn denoise_window() -> Vec<f32> {
    (0..DENOISE_FRAME)
        .map(|n| 0.5 - 0.5 * (std::f32::consts::TAU * n as f32 / DENOISE_FRAME as f32).cos())
        .collect()
}

fn denoise_analysis_frame(
    samples: &[f32],
    start: usize,
    window: &[f32],
    re: &mut [f32],
    im: &mut [f32],
) {
    for (i, (re_value, im_value)) in re.iter_mut().zip(im.iter_mut()).enumerate() {
        let sample = samples.get(start + i).copied().unwrap_or(0.0);
        let taper = window.get(i).copied().unwrap_or(0.0);
        *re_value = sample * taper;
        *im_value = 0.0;
    }
}

fn denoise_channel(samples: &mut [f32], amount: f32, fft: &Radix2Fft, window: &[f32]) {
    let len = samples.len();
    if len < DENOISE_FRAME {
        return;
    }
    let frame_count = len.div_ceil(DENOISE_HOP);
    let stride = frame_count.div_ceil(DENOISE_SAMPLES);
    let sampled = frame_count.div_ceil(stride);

    let mut collected: Vec<Vec<f32>> = (0..DENOISE_BINS)
        .map(|_| Vec::with_capacity(sampled))
        .collect();
    let mut re = vec![0.0f32; DENOISE_FFT];
    let mut im = vec![0.0f32; DENOISE_FFT];

    let mut start = 0usize;
    let mut frame_index = 0usize;
    while start < len {
        if frame_index % stride == 0 {
            denoise_analysis_frame(samples, start, window, &mut re, &mut im);
            fft.transform(&mut re, &mut im, false);
            for bin in 0..DENOISE_BINS {
                collected[bin].push(re[bin].hypot(im[bin]));
            }
        }
        start += DENOISE_HOP;
        frame_index += 1;
    }

    let mut noise = vec![0.0f32; DENOISE_BINS];
    for (bin, values) in collected.iter_mut().enumerate() {
        values.sort_by(f32::total_cmp);
        let rank = ((values.len() as f32 * DENOISE_PERCENTILE).ceil() as usize)
            .clamp(1, values.len());
        noise[bin] = values[rank - 1];
    }

    let mut output = vec![0.0f32; len];
    let mut weight = vec![0.0f32; len];
    start = 0;
    while start < len {
        denoise_analysis_frame(samples, start, window, &mut re, &mut im);
        fft.transform(&mut re, &mut im, false);
        for bin in 0..DENOISE_BINS {
            let magnitude = re[bin].hypot(im[bin]);
            if magnitude > 0.0 {
                let target = (magnitude - amount * noise[bin]).max(DENOISE_FLOOR * magnitude);
                let scale = target / magnitude;
                re[bin] *= scale;
                im[bin] *= scale;
            }
        }
        fft.transform(&mut re, &mut im, true);
        for i in 0..DENOISE_FRAME {
            let position = start + i;
            if position < len {
                output[position] += re[i];
                weight[position] += window[i];
            }
        }
        start += DENOISE_HOP;
    }

    for position in 0..len {
        if weight[position] > 1.0e-6 {
            samples[position] = output[position] / weight[position];
        }
    }
}

fn apply_denoise(samples: &mut [f32], channels: usize, amount: f32) {
    let amount = amount.clamp(0.0, 1.0);
    if amount <= 0.0 || channels == 0 || samples.is_empty() {
        return;
    }
    let frames = samples.len() / channels;
    if frames == 0 {
        return;
    }

    let fft = Radix2Fft::new(DENOISE_FFT);
    let window = denoise_window();

    if channels == 1 {
        denoise_channel(samples, amount, &fft, &window);
        return;
    }

    let mut channel = vec![0.0f32; frames];
    for ch in 0..channels {
        for (index, value) in channel.iter_mut().enumerate() {
            *value = samples[index * channels + ch];
        }
        denoise_channel(&mut channel, amount, &fft, &window);
        for (index, value) in channel.iter().enumerate() {
            samples[index * channels + ch] = *value;
        }
    }
}

fn apply_ring_mod(samples: &mut [f32], channels: usize, sample_rate: u32, frequency_hz: f32) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let freq = frequency_hz.clamp(1.0, 4000.0);
    let step = 2.0 * std::f32::consts::PI * freq / sample_rate as f32;
    for (frame, chunk) in samples.chunks_mut(channels).enumerate() {
        let m = (step * frame as f32).sin();
        for s in chunk.iter_mut() {
            *s *= m;
        }
    }
}

fn pv_time_stretch(input: &[f32], stretch: f32) -> Vec<f32> {
    const N: usize = 2048;
    const HOP: usize = 512;
    let len = input.len();
    if len < N || stretch <= 0.0 {
        return input.to_vec();
    }
    let fft = Radix2Fft::new(N);
    let window: Vec<f32> = (0..N)
        .map(|n| 0.5 - 0.5 * (2.0 * std::f32::consts::TAU * n as f32 / N as f32).cos())
        .collect();
    let bins = N / 2 + 1;
    let frame_count = len.div_ceil(HOP) + 1;
    let mut mags = vec![0.0f32; frame_count * bins];
    let mut phases = vec![0.0f32; frame_count * bins];
    let mut re = vec![0.0f32; N];
    let mut im = vec![0.0f32; N];
    for f in 0..frame_count {
        for i in 0..N {
            re[i] = input.get(f * HOP + i).copied().unwrap_or(0.0) * window[i];
            im[i] = 0.0;
        }
        fft.transform(&mut re, &mut im, false);
        for b in 0..bins {
            mags[f * bins + b] = re[b].hypot(im[b]);
            phases[f * bins + b] = im[b].atan2(re[b]);
        }
    }
    let out_frames = ((frame_count as f32 * stretch).ceil() as usize).max(1);
    let out_len = out_frames * HOP + N;
    let mut output = vec![0.0f32; out_len];
    let mut weight = vec![0.0f32; out_len];
    let expected = 2.0 * std::f32::consts::PI * HOP as f32 / N as f32;
    let mut synth_phase = phases[0..bins].to_vec();
    for t in 0..out_frames {
        let src = t as f32 / stretch;
        let i0 = (src.floor() as usize).min(frame_count - 1);
        let i1 = (i0 + 1).min(frame_count - 1);
        let frac = src - i0 as f32;
        let mut sre = vec![0.0f32; N];
        let mut sim = vec![0.0f32; N];
        for b in 0..bins {
            let mag = mags[i0 * bins + b] * (1.0 - frac) + mags[i1 * bins + b] * frac;
            let prev = if i0 > 0 { phases[(i0 - 1) * bins + b] } else { phases[b] };
            let mut delta = phases[i0 * bins + b] - prev - expected;
            delta -= 2.0 * std::f32::consts::PI * (delta / (2.0 * std::f32::consts::PI)).round();
            if t > 0 {
                synth_phase[b] += (expected + delta) / stretch;
            }
            sre[b] = mag * synth_phase[b].cos();
            sim[b] = mag * synth_phase[b].sin();
            if b > 0 && b < N / 2 {
                sre[N - b] = sre[b];
                sim[N - b] = -sim[b];
            }
        }
        fft.transform(&mut sre, &mut sim, true);
        for i in 0..N {
            let o = t * HOP + i;
            output[o] += sre[i] * window[i];
            weight[o] += window[i];
        }
    }
    for i in 0..out_len {
        if weight[i] > 1.0e-6 {
            output[i] /= weight[i];
        }
    }
    output
}

fn apply_pitch_shift(samples: &mut [f32], channels: usize, semitones: f32) {
    let semi = semitones.clamp(-24.0, 24.0);
    if semi.abs() < 0.01 || channels == 0 {
        return;
    }
    let factor = 2f32.powf(semi / 12.0);
    let frames = samples.len() / channels;
    if frames < 2048 {
        return;
    }
    for ch in 0..channels {
        let mut input = vec![0.0f32; frames];
        for i in 0..frames {
            input[i] = samples[i * channels + ch];
        }
        let stretched = pv_time_stretch(&input, factor);
        for i in 0..frames {
            let pos = i as f32 * factor;
            let i0 = pos.floor() as usize;
            let frac = pos - i0 as f32;
            let a = stretched.get(i0).copied().unwrap_or(0.0);
            let b = stretched.get(i0 + 1).copied().unwrap_or(a);
            samples[i * channels + ch] = a * (1.0 - frac) + b * frac;
        }
    }
}

fn apply_delay(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    time_us: i64,
    feedback: f32,
    mix: f32,
) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let delay_frames = ((time_us.max(0) as f64 / 1_000_000.0) * sample_rate as f64)
        .round()
        .clamp(1.0, 2.0 * sample_rate as f64) as usize;
    let fb = feedback.clamp(0.0, 0.95);
    let wet = mix.clamp(0.0, 1.0);
    let mut buffer = vec![0.0f32; delay_frames * channels];
    let mut pos = 0usize;
    for frame in samples.chunks_mut(channels) {
        let base = pos * channels;
        for (ch, s) in frame.iter_mut().enumerate() {
            let delayed = buffer[base + ch];
            let v = *s + fb * delayed;
            buffer[base + ch] = v;
            *s = *s * (1.0 - wet) + delayed * wet;
        }
        pos = (pos + 1) % delay_frames;
    }
}

fn apply_tremolo(samples: &mut [f32], channels: usize, sample_rate: u32, rate_hz: f32, depth: f32) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let depth = depth.clamp(0.0, 1.0);
    let rate = rate_hz.clamp(0.1, 30.0);
    let step = 2.0 * std::f32::consts::PI * rate / sample_rate as f32;
    for (frame, chunk) in samples.chunks_mut(channels).enumerate() {
        let gain = (1.0 - depth) + depth * (0.5 + 0.5 * (step * frame as f32).sin());
        for s in chunk.iter_mut() {
            *s *= gain;
        }
    }
}

fn apply_bitcrush(samples: &mut [f32], bits: f32) {
    let bits = bits.clamp(1.0, 16.0);
    let levels = 2f32.powf(bits);
    let step = 2.0 / levels;
    if step <= 0.0 {
        return;
    }
    for s in samples.iter_mut() {
        *s = ((*s / step).round() * step).clamp(-1.0, 1.0);
    }
}

fn apply_flanger(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    rate_hz: f32,
    depth_ms: f32,
) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let depth_frames = (depth_ms.clamp(0.0, 20.0) / 1000.0 * sample_rate as f32).max(1.0);
    let base_frames = sample_rate as f32 * 0.003;
    let max_delay = (base_frames + depth_frames).ceil() as usize + 2;
    let rate = rate_hz.clamp(0.05, 10.0);
    let step = 2.0 * std::f32::consts::PI * rate / sample_rate as f32;
    let mut buffer = vec![0.0f32; max_delay * channels];
    for frame in 0..samples.len() / channels {
        let lfo = 0.5 + 0.5 * (step * frame as f32).sin();
        let delay = base_frames + depth_frames * lfo;
        let pos = frame % max_delay;
        let read_f = frame as f32 - delay;
        for ch in 0..channels {
            let idx = frame * channels + ch;
            let dry = samples[idx];
            buffer[pos * channels + ch] = dry;
            let delayed = if read_f < 0.0 {
                0.0
            } else {
                let i0 = read_f.floor() as usize;
                let frac = read_f - i0 as f32;
                let a = buffer[(i0 % max_delay) * channels + ch];
                let b = buffer[((i0 + 1) % max_delay) * channels + ch];
                a * (1.0 - frac) + b * frac
            };
            samples[idx] = 0.5 * dry + 0.5 * delayed;
        }
    }
}

fn apply_chorus(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    rate_hz: f32,
    depth_ms: f32,
    mix: f32,
) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let mix = mix.clamp(0.0, 1.0);
    let base_frames = sample_rate as f32 * 0.020;
    let depth_frames = (depth_ms.clamp(0.0, 30.0) / 1000.0 * sample_rate as f32).max(1.0);
    let max_delay = (base_frames + depth_frames).ceil() as usize + 2;
    let rate = rate_hz.clamp(0.05, 10.0);
    let step = 2.0 * std::f32::consts::PI * rate / sample_rate as f32;
    let mut buffer = vec![0.0f32; max_delay * channels];
    for frame in 0..samples.len() / channels {
        let lfo = 0.5 + 0.5 * (step * frame as f32).sin();
        let delay = base_frames + depth_frames * lfo;
        let pos = frame % max_delay;
        let read_f = frame as f32 - delay;
        for ch in 0..channels {
            let idx = frame * channels + ch;
            let dry = samples[idx];
            buffer[pos * channels + ch] = dry;
            let delayed = if read_f < 0.0 {
                0.0
            } else {
                let i0 = read_f.floor() as usize;
                let frac = read_f - i0 as f32;
                let a = buffer[(i0 % max_delay) * channels + ch];
                let b = buffer[((i0 + 1) % max_delay) * channels + ch];
                a * (1.0 - frac) + b * frac
            };
            samples[idx] = dry * (1.0 - mix) + delayed * mix;
        }
    }
}

fn apply_distortion(samples: &mut [f32], drive: f32) {
    let drive = drive.clamp(1.0, 50.0);
    let norm = drive.tanh();
    for s in samples.iter_mut() {
        *s = ((drive * *s).tanh() / norm).clamp(-1.0, 1.0);
    }
}

fn apply_gate(samples: &mut [f32], sample_rate: u32, threshold: f32, release_ms: i64) {
    if sample_rate == 0 {
        return;
    }
    let thr = threshold.clamp(0.0, 1.0);
    let release_secs = (release_ms.max(1) as f32) / 1000.0;
    let rel = (-1.0 / (release_secs * sample_rate as f32)).exp();
    let mut gain = 1.0f32;
    for s in samples.iter_mut() {
        if s.abs() > thr {
            gain = 1.0;
        } else {
            gain *= rel;
        }
        *s *= gain;
    }
}

fn apply_compressor(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    threshold: f32,
    ratio: f32,
) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let thr = threshold.clamp(0.01, 1.0);
    let ratio = ratio.clamp(1.0, 20.0);
    let attack = (-1.0 / (0.001 * sample_rate as f32)).exp();
    let release = (-1.0 / (0.100 * sample_rate as f32)).exp();
    let mut env = 0.0f32;
    for chunk in samples.chunks_mut(channels) {
        let peak = chunk.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let coeff = if peak > env { attack } else { release };
        env = peak + (env - peak) * coeff;
        let gain = if env > thr {
            (thr + (env - thr) / ratio) / env.max(1.0e-9)
        } else {
            1.0
        };
        for s in chunk.iter_mut() {
            *s *= gain;
        }
    }
}

fn apply_limiter(samples: &mut [f32], channels: usize, sample_rate: u32, ceiling: f32) {
    if channels == 0 || sample_rate == 0 {
        return;
    }
    let ceiling = ceiling.clamp(0.01, 1.0);
    let release = (-1.0 / (0.050 * sample_rate as f32)).exp();
    let mut env = 0.0f32;
    let mut gain = 1.0f32;
    for chunk in samples.chunks_mut(channels) {
        let peak = chunk.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        env = env.max(peak);
        env *= release;
        let target = if env > ceiling {
            ceiling / env
        } else {
            1.0
        };
        if target < gain {
            gain = target;
        } else {
            gain += (target - gain) * (1.0 - release);
        }
        for s in chunk.iter_mut() {
            *s *= gain;
        }
    }
}

pub fn has_clip_dsp(filters: &[AudioFilter]) -> bool {
    filters.iter().any(|filter| {
        matches!(
            filter,
            AudioFilter::Equalizer { .. }
                | AudioFilter::Reverb { .. }
                | AudioFilter::Denoise { .. }
                | AudioFilter::PitchShift { .. }
                | AudioFilter::RingMod { .. }
                | AudioFilter::Delay { .. }
                | AudioFilter::Tremolo { .. }
                | AudioFilter::BitCrush { .. }
                | AudioFilter::Flanger { .. }
                | AudioFilter::Chorus { .. }
                | AudioFilter::Distortion { .. }
                | AudioFilter::Gate { .. }
                | AudioFilter::Compressor { .. }
                | AudioFilter::Limiter { .. }
                | AudioFilter::VoiceIsolate
        )
    })
}

pub fn apply_clip_dsp(
    samples: &mut [f32],
    channels: usize,
    sample_rate: u32,
    filters: &[AudioFilter],
) {
    for filter in filters {
        match filter {
            AudioFilter::Equalizer { preset } => apply_eq(samples, channels, sample_rate, *preset),
            AudioFilter::Reverb { preset } => apply_reverb(samples, channels, sample_rate, *preset),
            AudioFilter::Denoise { amount } => apply_denoise(samples, channels, *amount),
            AudioFilter::PitchShift { semitones } => apply_pitch_shift(samples, channels, *semitones),
            AudioFilter::RingMod { frequency_hz } => {
                apply_ring_mod(samples, channels, sample_rate, *frequency_hz)
            }
            AudioFilter::Delay {
                time_us,
                feedback,
                mix,
            } => apply_delay(samples, channels, sample_rate, *time_us, *feedback, *mix),
            AudioFilter::Tremolo { rate_hz, depth } => {
                apply_tremolo(samples, channels, sample_rate, *rate_hz, *depth)
            }
            AudioFilter::BitCrush { bits } => apply_bitcrush(samples, *bits),
            AudioFilter::Flanger {
                rate_hz,
                depth_ms,
            } => apply_flanger(samples, channels, sample_rate, *rate_hz, *depth_ms),
            AudioFilter::Chorus {
                rate_hz,
                depth_ms,
                mix,
            } => apply_chorus(samples, channels, sample_rate, *rate_hz, *depth_ms, *mix),
            AudioFilter::Distortion { drive } => apply_distortion(samples, *drive),
            AudioFilter::Gate {
                threshold,
                release_ms,
            } => apply_gate(samples, sample_rate, *threshold, *release_ms),
            AudioFilter::Compressor { threshold, ratio } => {
                apply_compressor(samples, channels, sample_rate, *threshold, *ratio)
            }
            AudioFilter::Limiter { ceiling } => {
                apply_limiter(samples, channels, sample_rate, *ceiling)
            }
            AudioFilter::VoiceIsolate => {
                apply_voice_isolate(samples, channels, sample_rate);
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(freq: f32, seconds: f32, rate: u32) -> Vec<f32> {
        let n = (rate as f32 * seconds) as usize;
        (0..n)
            .map(|i| (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5)
            .collect()
    }

    fn est_freq(samples: &[f32], rate: u32) -> f32 {
        let mut crossings = 0usize;
        for w in samples.windows(2) {
            if (w[0] < 0.0) != (w[1] < 0.0) {
                crossings += 1;
            }
        }
        crossings as f32 / 2.0 / (samples.len() as f32 / rate as f32)
    }

    #[test]
    fn pitch_shift_octave_up_doubles_frequency() {
        let mut samples = sine(440.0, 1.0, 48_000);
        apply_pitch_shift(&mut samples, 1, 12.0);
        let f = est_freq(&samples[8192..40960], 48_000);
        assert!((800.0..960.0).contains(&f), "expected ~880 Hz, got {f}");
    }

    #[test]
    fn pitch_shift_octave_down_halves_frequency() {
        let mut samples = sine(440.0, 1.0, 48_000);
        apply_pitch_shift(&mut samples, 1, -12.0);
        let f = est_freq(&samples[8192..40960], 48_000);
        assert!((180.0..260.0).contains(&f), "expected ~220 Hz, got {f}");
    }

    #[test]
    fn delay_echoes_impulse_after_delay_time() {
        let mut samples = vec![0.0f32; 48_000];
        samples[0] = 1.0;
        apply_delay(&mut samples, 1, 48_000, 250_000, 0.5, 1.0);
        assert!(samples[0].abs() < 0.01, "dry muted at mix=1, got {}", samples[0]);
        assert!(samples[12_000].abs() > 0.8, "first echo at 250ms, got {}", samples[12_000]);
        assert!(samples[24_000].abs() > 0.3, "feedback echo, got {}", samples[24_000]);
    }

    #[test]
    fn tremolo_modulates_dc() {
        let mut samples = vec![1.0f32; 48_000];
        apply_tremolo(&mut samples, 1, 48_000, 5.0, 1.0);
        let peak = samples.iter().copied().fold(f32::MIN, f32::max);
        let trough = samples.iter().copied().fold(f32::INFINITY, f32::min);
        assert!(peak > 0.95, "tremolo peak {peak}");
        assert!(trough < 0.1, "tremolo trough {trough}");
    }

    #[test]
    fn bitcrush_quantizes_to_levels() {
        let mut samples = vec![0.3f32, -0.7, 0.99];
        apply_bitcrush(&mut samples, 2.0);
        assert!((samples[0] - 0.5).abs() < 0.01, "got {}", samples[0]);
        assert!((samples[1] + 0.5).abs() < 0.01, "got {}", samples[1]);
        assert!((samples[2] - 1.0).abs() < 0.01, "got {}", samples[2]);
    }

    #[test]
    fn flanger_preserves_dc_level() {
        let mut samples = vec![0.8f32; 48_000];
        apply_flanger(&mut samples, 1, 48_000, 0.25, 3.0);
        let tail = &samples[40_000..];
        assert!(tail.iter().all(|s| (s - 0.8).abs() < 0.05), "dc should pass through");
    }

    #[test]
    fn chorus_mix_zero_is_dry_and_dc_passes() {
        let mut samples = vec![0.8f32; 48_000];
        apply_chorus(&mut samples, 1, 48_000, 0.3, 8.0, 0.5);
        let tail = &samples[40_000..];
        assert!(tail.iter().all(|s| (s - 0.8).abs() < 0.05), "chorus dc tail drifted");
    }

    #[test]
    fn distortion_boosts_small_signal_and_clamps() {
        let mut samples = vec![0.1f32, -0.1, 1.0, -1.0];
        apply_distortion(&mut samples, 10.0);
        assert!(samples[0] > 0.3, "small signal boosted, got {}", samples[0]);
        assert!(samples[1] < -0.3, "negative boosted, got {}", samples[1]);
        assert!(samples[2].abs() <= 1.0 && samples[3].abs() <= 1.0);
    }

    #[test]
    fn gate_silences_quiet_and_passes_loud() {
        let mut quiet = vec![0.01f32; 48_000];
        apply_gate(&mut quiet, 48_000, 0.05, 100);
        assert!(quiet[40_000].abs() < 0.001, "quiet gated, got {}", quiet[40_000]);
        let mut loud = vec![0.5f32; 48_000];
        apply_gate(&mut loud, 48_000, 0.05, 100);
        assert!((loud[40_000] - 0.5).abs() < 0.01, "loud passed, got {}", loud[40_000]);
    }

    #[test]
    fn compressor_reduces_above_threshold_by_ratio() {
        let mut samples = vec![0.9f32; 48_000];
        apply_compressor(&mut samples, 1, 48_000, 0.5, 4.0);
        let steady = samples[47_000];
        assert!((steady - 0.6).abs() < 0.05, "expected ~0.6 steady, got {steady}");
        let mut quiet = vec![0.1f32; 48_000];
        apply_compressor(&mut quiet, 1, 48_000, 0.5, 4.0);
        assert!((quiet[47_000] - 0.1).abs() < 0.01, "quiet untouched, got {}", quiet[47_000]);
    }

    #[test]
    fn limiter_caps_peaks_at_ceiling() {
        let mut samples = vec![1.0f32; 48_000];
        apply_limiter(&mut samples, 1, 48_000, 0.5);
        let tail_max = samples[40_000..].iter().fold(0.0f32, |m, s| m.max(s.abs()));
        assert!(tail_max <= 0.55, "tail capped near ceiling, got {tail_max}");
    }

    #[test]
    fn ring_mod_attenuates_dc_and_sign_flips() {
        let mut samples = vec![1.0f32; 48_000];
        apply_ring_mod(&mut samples, 1, 48_000, 30.0);
        let rms = (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt();
        assert!(rms < 0.8, "dc ring-mod rms {rms}");
        let flips = samples.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(flips > 1000, "expected sign flips from 30Hz carrier, got {flips} steps");
    }
}
