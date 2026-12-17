use crate::mix::{MixConfig, RealtimeMixer, frames_to_micros, micros_to_frames};
use miniter_domain::{Project, Timestamp};
use std::collections::HashMap;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use super::{OutputDevice, OutputStream};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[cfg(target_arch = "wasm32")]
mod web;

pub struct PreviewPlayer {
    mixer: Arc<RealtimeMixer>,
    #[cfg(not(target_arch = "wasm32"))]
    stream: OutputStream,
    #[cfg(not(target_arch = "wasm32"))]
    cursor: Arc<AtomicU64>,
    #[cfg(not(target_arch = "wasm32"))]
    playing: Arc<AtomicBool>,
    #[cfg(target_arch = "wasm32")]
    stream: web::Scheduler,
}

impl PreviewPlayer {
    pub fn new(project: &Project) -> Result<Self, String> {
        Self::new_with_source_map(project, None)
    }

    pub fn new_with_source_map(
        project: &Project,
        sources: Option<&HashMap<String, Vec<u8>>>,
    ) -> Result<Self, String> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let device = OutputDevice::select(None, None).map_err(|e| e.to_string())?;
            let format = device.format();
            let config = MixConfig {
                channels: format.channels,
                sample_rate: format.sample_rate,
            };
            let mixer = Arc::new(
                RealtimeMixer::new_with_source_map(project, config, sources)
                    .map_err(|e| e.to_string())?,
            );
            let cursor = Arc::new(AtomicU64::new(0));
            let playing = Arc::new(AtomicBool::new(false));
            let render = mixer.clone();
            let position = cursor.clone();
            let active = playing.clone();
            let stream = device
                .open_source(move |out| {
                    if !active.load(Ordering::Acquire) {
                        out.fill(0.0);
                        return;
                    }
                    let start = position.load(Ordering::Acquire);
                    render.render_into(start as usize, out);
                    let end = start + (out.len() / format.channels as usize) as u64;
                    if position
                        .compare_exchange(start, end, Ordering::AcqRel, Ordering::Acquire)
                        .is_err()
                    {
                        out.fill(0.0);
                    }
                })
                .map_err(|e| e.to_string())?;
            Ok(Self {
                mixer,
                stream,
                cursor,
                playing,
            })
        }
        #[cfg(target_arch = "wasm32")]
        {
            let ctx = web_sys::AudioContext::new().map_err(|e| format!("AudioContext: {e:?}"))?;
            let config = MixConfig {
                sample_rate: ctx.sample_rate() as u32,
                channels: 2,
            };
            let result = (|| {
                let mixer = Arc::new(
                    RealtimeMixer::new_with_source_map(project, config, sources)
                        .map_err(|e| e.to_string())?,
                );
                let stream = web::Scheduler::new(ctx.clone(), mixer.clone())
                    .map_err(|e| format!("audio scheduler: {e:?}"))?;
                Ok(Self { mixer, stream })
            })();
            if result.is_err() {
                let _ = ctx.close();
            }
            result
        }
    }

    pub fn position(&self) -> Timestamp {
        #[cfg(not(target_arch = "wasm32"))]
        let frame = self.cursor.load(Ordering::Acquire) as usize;
        #[cfg(target_arch = "wasm32")]
        let frame = self.stream.position();
        Timestamp::from_micros(frames_to_micros(frame, self.mixer.sample_rate()))
    }

    pub fn peaks(&self) -> (f32, f32) {
        self.mixer.take_peaks()
    }

    pub fn seek(&self, timestamp: Timestamp) {
        let frame = micros_to_frames(timestamp.0, self.mixer.sample_rate());
        #[cfg(not(target_arch = "wasm32"))]
        self.cursor.store(frame as u64, Ordering::Release);
        #[cfg(target_arch = "wasm32")]
        self.stream.seek(frame);
    }

    pub fn play(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.playing.store(true, Ordering::Release);
            if let Err(e) = self.stream.play() {
                self.playing.store(false, Ordering::Release);
                log::warn!("audio preview: {e}");
            }
        }
        #[cfg(target_arch = "wasm32")]
        self.stream.play();
    }

    pub fn pause(&self) {
        #[cfg(not(target_arch = "wasm32"))]
        self.playing.store(false, Ordering::Release);
        let _ = self.stream.pause();
    }

    pub fn stop(&self) {
        self.pause();
        self.seek(Timestamp::ZERO);
    }
}
