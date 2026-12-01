//! Pitch-preserving voice tempo. At normal speed samples go directly from the file decoder
//! to the mixer. The 256-frame phase vocoder is allocated only when tempo actually changes.
use super::{EngineAudioSource, FileAudioDecoder};
use bevy::{audio::{ChannelCount, Decodable, SampleRate, Source}, prelude::{Asset, Component}, reflect::TypePath};
use std::{f32::consts::{PI, TAU}, sync::{Arc, LazyLock, atomic::{AtomicU32, Ordering}}, time::Duration};
use symphonia_core::dsp::{complex::Complex32, fft::{Fft, Ifft}};

const N: usize = 256;
// In the source filter's automatic-overlap mode, time scales 1/3..1 select four windows.
const HOP: usize = N / 4;
const BINS: usize = N / 2 + 1;

#[derive(Component, Clone, Debug)]
pub(crate) struct VoiceTempo(Arc<AtomicU32>);
impl Default for VoiceTempo {
    fn default() -> Self { Self(Arc::new(AtomicU32::new(1.0f32.to_bits()))) }
}
impl VoiceTempo {
    pub(crate) fn set(&self, speed: f32) { self.0.store(speed.to_bits(), Ordering::Relaxed); }
    fn get(&self) -> f32 { f32::from_bits(self.0.load(Ordering::Relaxed)) }
}

#[derive(Asset, TypePath, Clone)]
pub(crate) struct VoiceAudio {
    pub(crate) file: EngineAudioSource,
    pub(crate) tempo: VoiceTempo,
}
impl Decodable for VoiceAudio {
    type Decoder = VoiceDecoder;
    fn decoder(&self) -> VoiceDecoder { VoiceDecoder::new(self.file.decoder(), self.tempo.clone()) }
}

pub(crate) struct VoiceDecoder {
    source: FileAudioDecoder,
    tempo: VoiceTempo,
    direct_left: usize,
    processor: Option<Vocoder>,
    draining: bool,
}
impl VoiceDecoder {
    fn new(source: FileAudioDecoder, tempo: VoiceTempo) -> Self {
        Self { source, tempo, direct_left: 0, processor: None, draining: false }
    }
}
impl Iterator for VoiceDecoder {
    type Item = f32;
    fn next(&mut self) -> Option<f32> {
        if self.direct_left > 0 {
            self.direct_left -= 1;
            return self.source.next();
        }
        if let Some(processor) = self.processor.as_mut() {
            if let Some(sample) = processor.take_output() { return Some(sample); }
            if self.draining {
                if let Some(sample) = processor.take_raw() { return Some(sample); }
                self.processor = None;
                self.draining = false;
            }
        }
        let speed = self.tempo.get();
        if speed == 1.0 {
            // The vocoder reads ahead by one window. Return those real samples before
            // switching back to direct decoding, without seeking or restarting the clip.
            if let Some(processor) = self.processor.as_mut() {
                self.draining = true;
                if let Some(sample) = processor.take_raw() { return Some(sample); }
                self.processor = None;
                self.draining = false;
            }
            self.direct_left = HOP * usize::from(self.channels().get()) - 1;
            return self.source.next();
        }
        let processor = self.processor.get_or_insert_with(|| Vocoder::new(&mut self.source));
        processor.process(&mut self.source, speed);
        processor.take_output()
    }
}
impl Source for VoiceDecoder {
    fn current_span_len(&self) -> Option<usize> { None }
    fn channels(&self) -> ChannelCount { self.source.channels() }
    fn sample_rate(&self) -> SampleRate { self.source.sample_rate() }
    // Future rate changes are unknowable; completion is observed at the sink, not estimated.
    fn total_duration(&self) -> Option<Duration> { None }
}

static WINDOW: LazyLock<[f32; N]> = LazyLock::new(|| std::array::from_fn(|i| {
    let x = (PI * (i as f32 + 0.5) / N as f32).sin();
    (PI * 0.5 * x * x).sin()
}));

struct Vocoder {
    channels: usize,
    fft: Fft,
    ifft: Ifft,
    spectrum: Box<[Complex32; N]>,
    // Separate histories per channel; input/output rings store interleaved frames.
    phases: Vec<[[f32; 2]; BINS]>,
    input: Vec<f32>,
    output: Vec<f32>,
    weights: [f32; N],
    read: usize,
    write: usize,
    valid: usize,
    output_left: usize,
    lane: usize,
    fractional_hop: f32,
    previous_hop: usize,
}
impl Vocoder {
    fn new(source: &mut FileAudioDecoder) -> Self {
        let channels = usize::from(source.channels().get());
        let mut input = vec![0.0; N * channels];
        let mut count = 0;
        for (dst, value) in input.iter_mut().zip(source.by_ref()) { *dst = value; count += 1; }
        Self { channels, fft: Fft::new(N), ifft: Ifft::new(N), spectrum: Box::new([Complex32::default(); N]),
            phases: vec![[[0.0; 2]; BINS]; channels], input, output: vec![0.0; N * channels],
            weights: [0.0; N], read: 0, write: 0, valid: count / channels, output_left: 0,
            lane: 0, fractional_hop: 0.0, previous_hop: 0 }
    }

    fn take_output(&mut self) -> Option<f32> {
        if self.output_left == 0 { return None; }
        let index = self.write * self.channels + self.lane;
        let sample = std::mem::take(&mut self.output[index]) / self.weights[self.write].max(0.001);
        self.lane += 1;
        if self.lane == self.channels {
            self.lane = 0;
            self.weights[self.write] = 0.0;
            self.write = (self.write + 1) % N;
            self.output_left -= 1;
        }
        Some(sample)
    }

    fn take_raw(&mut self) -> Option<f32> {
        if self.valid == 0 { return None; }
        let sample = self.input[self.read * self.channels + self.lane];
        self.lane += 1;
        if self.lane == self.channels {
            self.lane = 0;
            self.read = (self.read + 1) % N;
            self.valid -= 1;
        }
        Some(sample)
    }

    fn process(&mut self, source: &mut FileAudioDecoder, speed: f32) {
        if self.valid == 0 { return; }
        let consume = self.valid.min(HOP);
        self.fractional_hop += consume as f32 / speed;
        let hop = self.fractional_hop.floor() as usize;
        self.fractional_hop -= hop as f32;
        let window = &*WINDOW;
        let bins = &mut *self.spectrum;
        for (ch, phases) in self.phases.iter_mut().enumerate() {
            for (i, bin) in bins.iter_mut().enumerate() {
                *bin = Complex32::new(self.input[((self.read+i) % N)*self.channels+ch] * window[i], 0.0);
            }
            self.fft.fft_inplace(bins);
            for (k, phase) in phases.iter_mut().enumerate() {
                let analysis = bins[k].arg();
                let expected = TAU * k as f32 * (HOP as f32 / N as f32);
                let residual = (analysis - phase[0] - expected + PI).rem_euclid(TAU) - PI;
                let synthesis = if self.previous_hop == 0 { analysis } else {
                    (phase[1] + (expected + residual) * (self.previous_hop as f32 / HOP as f32)).rem_euclid(TAU)
                };
                *phase = [analysis, synthesis];
                bins[k] = Complex32::from_polar(bins[k].norm(), synthesis);
                if k != 0 && k != N/2 { bins[N-k] = bins[k].conj(); }
            }
            self.ifft.ifft_inplace(bins);
            for (i, bin) in bins.iter().enumerate() {
                self.output[((self.write+i) % N)*self.channels+ch] += window[i] * bin.re;
            }
        }
        for (i, w) in window.iter().enumerate() { self.weights[(self.write+i) % N] += w * w; }
        self.previous_hop = hop;
        self.output_left = hop;
        self.valid -= consume;
        for i in 0..consume {
            let start = ((self.read+i) % N) * self.channels;
            let mut real = true;
            for dst in &mut self.input[start..start+self.channels] {
                *dst = source.next().unwrap_or_else(|| { real = false; 0.0 });
            }
            self.valid += usize::from(real);
        }
        self.read = (self.read + consume) % N;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn double_tempo_halves_length_without_doubling_pitch() {
        let tone = (0..48000).map(|i| (TAU * 375.0 * i as f32 / 48000.0).sin()).collect::<Vec<_>>();
        let source = rodio::buffer::SamplesBuffer::new(ChannelCount::MIN, SampleRate::new(48000).unwrap(), tone);
        let tempo = VoiceTempo::default();
        tempo.set(2.0);
        let samples: Vec<_> = VoiceDecoder::new(Box::new(source), tempo).collect();
        assert_eq!(samples.len(), 24000);
        let crossings = samples[2000..22000].windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count();
        assert!((155..=157).contains(&crossings));
    }
}
