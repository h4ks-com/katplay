//! Playing the console's sound: the session's thread hands PCM to a queue,
//! and one thread of our own owns the output device and drains it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{BufferSize, ErrorKind, FromSample, SampleFormat, SizedSample, Stream, StreamConfig};

use crate::Error;

/// The frames one request to the device holds: ten milliseconds at 48 kHz.
const FRAMES: u32 = 480;
/// How long the playing thread waits for sound before it checks whether to stop.
const WAIT: Duration = Duration::from_millis(20);
/// The most samples queued before the oldest make way, in each of the two queues: half a
/// second of stereo at 48 kHz.
const QUEUED: usize = 48_000;

/// The thread that plays the sound. Dropping it stops the device.
#[derive(Debug)]
pub(crate) struct Output {
    queue: Arc<Queue>,
    stopped: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Output {
    pub(crate) fn open(faults: Arc<Mutex<Vec<String>>>) -> Self {
        let queue = Arc::new(Queue {
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
        });
        let stopped = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let (queue, stopped) = (Arc::clone(&queue), Arc::clone(&stopped));
            move || play(&queue, &stopped, &faults)
        });
        Self {
            queue,
            stopped,
            thread: Some(thread),
        }
    }

    pub(crate) fn queue(&self) -> Arc<Queue> {
        Arc::clone(&self.queue)
    }
}

impl Drop for Output {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed);
        self.queue.wake();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Debug, Default)]
struct State {
    /// The channels and rate of the sound, once the console said.
    shape: Option<(u32, u32)>,
    samples: VecDeque<i16>,
}

/// What the playing thread takes at once: the shape, when the console just gave it, and the samples.
type Batch = (Option<(u32, u32)>, Vec<i16>);

/// What the session's thread puts the sound into.
#[derive(Debug)]
pub(crate) struct Queue {
    state: Mutex<State>,
    ready: Condvar,
}

impl Queue {
    /// The shape of the sound that follows.
    pub(crate) fn set_shape(&self, channels: u32, rate: u32) {
        if let Ok(mut state) = self.state.lock() {
            state.shape = Some((channels, rate));
        }
    }

    /// Queue interleaved 16-bit samples; they play in the order they came.
    pub(crate) fn push(&self, samples: &[i16]) {
        if let Ok(mut state) = self.state.lock() {
            state.samples.extend(samples);
            let over = state.samples.len().saturating_sub(QUEUED);
            state.samples.drain(..over);
        }
        self.ready.notify_one();
    }

    /// The shape and everything queued, waiting a little when nothing is;
    /// `None` once stopped.
    fn next(&self, stopped: &AtomicBool) -> Option<Batch> {
        let mut state = self.state.lock().ok()?;
        while state.samples.is_empty() && !stopped.load(Ordering::Relaxed) {
            state = self.ready.wait_timeout(state, WAIT).ok()?.0;
        }
        if stopped.load(Ordering::Relaxed) {
            return None;
        }
        let shape = state.shape;
        let batch = state.samples.drain(..).collect();
        Some((shape, batch))
    }

    fn wake(&self) {
        self.ready.notify_one();
    }
}

/// Make the device once the sound has a shape, and keep it fed until stopped.
fn play(queue: &Queue, stopped: &AtomicBool, faults: &Arc<Mutex<Vec<String>>>) {
    let mut speaker: Option<(Speaker, (u32, u32))> = None;
    let mut refused: Option<(u32, u32)> = None;
    while let Some((shape, batch)) = queue.next(stopped) {
        let outdated = speaker
            .as_ref()
            .is_none_or(|(_, have)| Some(*have) != shape);
        if let Some(shape) = shape.filter(|shape| outdated && refused != Some(*shape)) {
            match Speaker::open(shape.0, shape.1, faults) {
                Ok(opened) => speaker = Some((opened, shape)),
                Err(error) => {
                    record(faults, &error);
                    refused = Some(shape);
                }
            }
        }
        if let Some((speaker, _)) = speaker.as_mut() {
            speaker.push(&batch);
        }
    }
}

/// One output stream, made, fed and dropped on the thread that made it.
struct Speaker {
    _stream: Stream,
    samples: Arc<Mutex<VecDeque<f32>>>,
    convert: Convert,
    /// The most device samples queued before the oldest make way: half a second.
    queued: usize,
}

impl Speaker {
    /// Play interleaved 16-bit samples of `channels` channels at `rate`
    /// frames a second, on the default device in the shape it plays best.
    fn open(channels: u32, rate: u32, faults: &Arc<Mutex<Vec<String>>>) -> Result<Self, Error> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or_else(|| failed("there is no output device"))?;
        let channels = usize::try_from(channels)
            .ok()
            .filter(|channels| *channels > 0)
            .ok_or_else(|| failed("the console sends no channels"))?;
        // Devices differ in rate, channels and format, so we play in the device's own shape and
        // convert the console's sound to it.
        let supported = device.default_output_config().map_err(failed)?;
        let format = supported.sample_format();
        let mut config = supported.config();
        let convert = Convert::new(
            (channels, rate),
            (usize::from(config.channels), config.sample_rate),
        );
        let queued = usize::from(config.channels)
            * usize::try_from(config.sample_rate / 2).unwrap_or(QUEUED);
        let samples = Arc::new(Mutex::new(VecDeque::new()));
        let frames = u32::try_from(u64::from(FRAMES) * u64::from(config.sample_rate) / 48_000)
            .unwrap_or(FRAMES);
        config.buffer_size = BufferSize::Fixed(frames);
        let stream = build(&device, &config, format, &samples, faults)
            .or_else(|source| {
                if source.kind() != ErrorKind::UnsupportedConfig {
                    return Err(source);
                }
                config.buffer_size = BufferSize::Default;
                build(&device, &config, format, &samples, faults)
            })
            .map_err(failed)?;
        stream.play().map_err(failed)?;
        Ok(Self {
            _stream: stream,
            samples,
            convert,
            queued,
        })
    }

    fn push(&mut self, samples: &[i16]) {
        let converted = self.convert.run(samples);
        if let Ok(mut queue) = self.samples.lock() {
            queue.extend(converted);
            let over = queue.len().saturating_sub(self.queued);
            queue.drain(..over);
        }
    }
}

/// Turns the console's interleaved frames into the device's: its channels, by copying the
/// ones both have, and its rate, by linear interpolation.
#[derive(Debug)]
struct Convert {
    from_channels: usize,
    to_channels: usize,
    /// Console frames per device frame.
    step: f64,
    /// Where the next device frame falls after `previous`, in console frames.
    position: f64,
    previous: Vec<f32>,
}

impl Convert {
    fn new((from_channels, from_rate): (usize, u32), (to_channels, to_rate): (usize, u32)) -> Self {
        Self {
            from_channels,
            to_channels: to_channels.max(1),
            step: f64::from(from_rate) / f64::from(to_rate.max(1)),
            position: 0.0,
            previous: vec![0.0; to_channels.max(1)],
        }
    }

    fn run(&mut self, samples: &[i16]) -> Vec<f32> {
        let mut out = Vec::new();
        for frame in samples.chunks_exact(self.from_channels) {
            let next = self.channels(frame);
            while self.position < 1.0 {
                #[allow(clippy::cast_possible_truncation, reason = "the weight is within 0..1")]
                let weight = self.position as f32;
                out.extend(
                    self.previous
                        .iter()
                        .zip(&next)
                        .map(|(before, after)| before + (after - before) * weight),
                );
                self.position += self.step;
            }
            self.position -= 1.0;
            self.previous = next;
        }
        out
    }

    /// One console frame in the device's channels: a mono console fills every channel,
    /// otherwise each channel takes the console's channel of the same place, or silence.
    fn channels(&self, frame: &[i16]) -> Vec<f32> {
        let sample = |index: usize| {
            frame
                .get(index)
                .map_or(0.0, |value| <f32 as FromSample<i16>>::from_sample_(*value))
        };
        (0..self.to_channels)
            .map(|channel| {
                if self.from_channels == 1 {
                    sample(0)
                } else {
                    sample(channel)
                }
            })
            .collect()
    }
}

fn build(
    device: &cpal::Device,
    config: &StreamConfig,
    format: SampleFormat,
    samples: &Arc<Mutex<VecDeque<f32>>>,
    faults: &Arc<Mutex<Vec<String>>>,
) -> Result<Stream, cpal::Error> {
    fn stream<T: SizedSample + FromSample<f32>>(
        device: &cpal::Device,
        config: &StreamConfig,
        queued: Arc<Mutex<VecDeque<f32>>>,
        errors: impl FnMut(cpal::Error) + Send + 'static,
    ) -> Result<Stream, cpal::Error> {
        device.build_output_stream(
            *config,
            move |data: &mut [T], _| fill(data, &queued),
            errors,
            None,
        )
    }
    let queued = Arc::clone(samples);
    let faults = Arc::clone(faults);
    let errors = move |error: cpal::Error| {
        if let Ok(mut faults) = faults.lock() {
            faults.push(error.to_string());
        }
    };
    match format {
        SampleFormat::I8 => stream::<i8>(device, config, queued, errors),
        SampleFormat::I16 => stream::<i16>(device, config, queued, errors),
        SampleFormat::I32 => stream::<i32>(device, config, queued, errors),
        SampleFormat::U8 => stream::<u8>(device, config, queued, errors),
        SampleFormat::U16 => stream::<u16>(device, config, queued, errors),
        SampleFormat::U32 => stream::<u32>(device, config, queued, errors),
        SampleFormat::F32 => stream::<f32>(device, config, queued, errors),
        SampleFormat::F64 => stream::<f64>(device, config, queued, errors),
        _ => Err(cpal::Error::new(ErrorKind::UnsupportedConfig)),
    }
}

/// Fill one request with the next samples, in order, and silence where the
/// queue ran dry.
fn fill<T: SizedSample + FromSample<f32>>(data: &mut [T], samples: &Mutex<VecDeque<f32>>) {
    let Ok(mut queue) = samples.lock() else {
        data.fill(T::from_sample(0.0));
        return;
    };
    let mut taken = 0;
    for slot in data.iter_mut() {
        let sample = queue.get(taken).copied();
        taken += usize::from(sample.is_some());
        *slot = T::from_sample(sample.unwrap_or(0.0));
    }
    queue.drain(..taken);
}

fn record(faults: &Arc<Mutex<Vec<String>>>, error: &Error) {
    if let Ok(mut faults) = faults.lock() {
        faults.push(error.to_string());
    }
}

fn failed(message: impl std::fmt::Display) -> Error {
    Error::Audio(message.to_string())
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Condvar;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::{Convert, Queue, State, fill};

    #[test]
    fn samples_play_in_order_and_silence_follows_an_empty_queue() {
        let samples = Mutex::new(VecDeque::from(vec![0.5_f32, -0.5, 1.0, -1.0]));
        let mut data = [0.0_f32; 4];
        fill(&mut data, &samples);
        assert_eq!(data, [0.5, -0.5, 1.0, -1.0], "every sample plays in order");
        assert!(samples.lock().map_or(true, |queue| queue.is_empty()));
        fill(&mut data, &samples);
        assert_eq!(data, [0.0; 4], "an empty queue is silence");
    }

    #[test]
    fn the_sound_takes_the_device_rate_and_channels() {
        let mut same = Convert::new((2, 48_000), (2, 48_000));
        assert_eq!(
            same.run(&[0, 0, 16_384, -16_384]).len(),
            4,
            "the same shape keeps every frame"
        );
        let mut slower = Convert::new((2, 48_000), (2, 44_100));
        let second = vec![0_i16; 2 * 48_000];
        let frames = slower.run(&second).len() / 2;
        assert!(
            (44_099..=44_101).contains(&frames),
            "48 kHz becomes 44.1 kHz, got {frames}"
        );
        let mut wider = Convert::new((1, 48_000), (6, 48_000));
        let out = wider.run(&[16_384, 16_384]);
        assert_eq!(out.len(), 12, "a mono frame fills six channels");
        assert!(out[6..].iter().all(|sample| (*sample - 0.5).abs() < 1e-3));
        let mut narrower = Convert::new((2, 48_000), (1, 48_000));
        assert_eq!(
            narrower.run(&[0, 0, 16_384, -16_384]).len(),
            2,
            "stereo keeps its left on mono"
        );
    }

    #[test]
    fn the_queue_hands_out_its_shape_with_what_it_got() {
        let queue = Queue {
            state: Mutex::new(State::default()),
            ready: Condvar::new(),
        };
        let stopped = AtomicBool::new(true);
        assert_eq!(
            queue.next(&stopped),
            None,
            "a stopped queue hands out nothing"
        );
        stopped.store(false, Ordering::Relaxed);
        queue.set_shape(2, 48_000);
        queue.push(&[7, 8]);
        assert_eq!(queue.next(&stopped), Some((Some((2, 48_000)), vec![7, 8])));
    }
}
