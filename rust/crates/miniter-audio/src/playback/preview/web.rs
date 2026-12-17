use crate::mix::RealtimeMixer;
use std::{cell::RefCell, rc::Rc, sync::Arc};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::{AudioBufferSourceNode, AudioContext};

const CHUNK: usize = 1024;
const LEAD: f64 = 0.05;
const HORIZON: f64 = 0.35;

struct Schedule {
    ctx: AudioContext,
    mixer: Arc<RealtimeMixer>,
    anchor: usize,
    start: Option<f64>,
    scheduled: usize,
    nodes: Vec<(f64, AudioBufferSourceNode)>,
    samples: Vec<f32>,
}

impl Schedule {
    fn position(&self) -> usize {
        let elapsed = self
            .start
            .map_or(0.0, |start| (self.ctx.current_time() - start).max(0.0));
        self.anchor
            .saturating_add((elapsed * self.ctx.sample_rate() as f64) as usize)
    }

    fn stop(&mut self) {
        self.anchor = self.position();
        self.start = None;
        for (_, node) in self.nodes.drain(..) {
            let _ = node.stop();
        }
        self.scheduled = 0;
    }

    fn schedule(&mut self) -> Result<(), JsValue> {
        let Some(start) = self.start else {
            return Ok(());
        };
        let now = self.ctx.current_time();
        self.nodes.retain(|(end, _)| *end > now);
        let rate = self.ctx.sample_rate() as f64;
        if start + self.scheduled as f64 / rate < now {
            self.scheduled = ((now + LEAD - start) * rate).ceil() as usize;
        }
        while start + self.scheduled as f64 / rate < now + HORIZON {
            let when = start + self.scheduled as f64 / rate;
            self.mixer
                .render_into(self.anchor + self.scheduled, &mut self.samples);
            let buffer = self.ctx.create_buffer(2, CHUNK as u32, rate as f32)?;
            let mut mono = [0.0; CHUNK];
            for channel in 0..2 {
                for (sample, pair) in mono.iter_mut().zip(self.samples.chunks_exact(2)) {
                    *sample = pair[channel];
                }
                buffer.copy_to_channel(&mono, channel as i32)?;
            }
            let source = self.ctx.create_buffer_source()?;
            source.set_buffer(Some(&buffer));
            source.connect_with_audio_node(&self.ctx.destination())?;
            source.start_with_when(when)?;
            self.nodes.push((when + CHUNK as f64 / rate, source));
            self.scheduled += CHUNK;
        }
        Ok(())
    }

    fn tick(&mut self) {
        if let Err(e) = self.schedule() {
            log::warn!("audio preview: {e:?}");
            self.stop();
        }
    }
}

pub(super) struct Scheduler {
    state: Rc<RefCell<Schedule>>,
    _tick: Closure<dyn FnMut()>,
    timer: i32,
}

impl Scheduler {
    pub fn new(ctx: AudioContext, mixer: Arc<RealtimeMixer>) -> Result<Self, JsValue> {
        let state = Rc::new(RefCell::new(Schedule {
            ctx,
            mixer,
            anchor: 0,
            start: None,
            scheduled: 0,
            nodes: Vec::new(),
            samples: vec![0.0; 2 * CHUNK],
        }));
        let schedule = state.clone();
        let tick =
            Closure::wrap(Box::new(move || schedule.borrow_mut().tick()) as Box<dyn FnMut()>);
        let timer = web_sys::window()
            .ok_or_else(|| JsValue::from_str("missing audio window"))?
            .set_interval_with_callback_and_timeout_and_arguments_0(
                tick.as_ref().unchecked_ref(),
                100,
            )?;
        Ok(Self {
            state,
            _tick: tick,
            timer,
        })
    }

    pub fn position(&self) -> usize {
        self.state.borrow().position()
    }

    pub fn play(&self) {
        let mut state = self.state.borrow_mut();
        let _ = state.ctx.resume();
        if state.start.is_none() {
            state.start = Some(state.ctx.current_time() + LEAD);
            state.tick();
        }
    }

    pub fn seek(&self, frame: usize) {
        let mut state = self.state.borrow_mut();
        let playing = state.start.is_some();
        state.stop();
        state.anchor = frame;
        if playing {
            state.start = Some(state.ctx.current_time() + LEAD);
            state.tick();
        }
    }

    pub fn pause(&self) {
        self.state.borrow_mut().stop()
    }
}

impl Drop for Scheduler {
    fn drop(&mut self) {
        if let Some(window) = web_sys::window() {
            window.clear_interval_with_handle(self.timer);
        }
        self.pause();
        let _ = self.state.borrow().ctx.close();
    }
}
