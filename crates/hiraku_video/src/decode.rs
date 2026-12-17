//! Optional container-to-codec adapter, driven by the host's update loop.
use crate::asset::EncodedMedia;
use crossbeam_channel::{Receiver, Sender, unbounded};
use hiraku_codec::*;
use std::collections::BTreeMap;

const VIDEO_QUEUE_LIMIT: usize = 3;
const AUDIO_QUEUE_LIMIT: usize = 24;
/// Expanded audio headroom before the first video frame is emitted so filling
/// the B-frame reorder window (or reaching EOF on very short clips) cannot
/// stall demuxing while the player's audio sink is still paused awaiting video.
const STARTUP_AUDIO_QUEUE_LIMIT: usize = 256;

/// Bounded min-PTS reorder buffer that converts decode-order decoder outputs
/// (e.g. H.264/HEVC B-frames from synchronous hardware decoders) into strictly
/// monotonic presentation-order frames normalized to start at `0`.
#[derive(Debug)]
struct FrameReorderBuffer<T> {
    depth: usize,
    next_seq: u64,
    first_timestamp: Option<i64>,
    buffered: BTreeMap<(i64, u64), T>,
}

impl<T> FrameReorderBuffer<T> {
    fn new(depth: usize) -> Self {
        Self {
            depth,
            next_seq: 0,
            first_timestamp: None,
            buffered: BTreeMap::new(),
        }
    }

    fn depth(&self) -> usize {
        self.depth
    }

    fn len(&self) -> usize {
        self.buffered.len()
    }

    fn has_emitted(&self) -> bool {
        self.first_timestamp.is_some()
    }

    fn normalize(&mut self, timestamp: i64) -> i64 {
        let first = *self.first_timestamp.get_or_insert(timestamp);
        timestamp.saturating_sub(first)
    }

    fn push(&mut self, timestamp: i64, frame: T) -> Option<(i64, T)> {
        if self.depth == 0 {
            return Some((self.normalize(timestamp), frame));
        }
        let seq = self.next_seq;
        self.next_seq = self.next_seq.wrapping_add(1);
        self.buffered.insert((timestamp, seq), frame);
        if self.buffered.len() > self.depth {
            let ((ts, _), ready) = self
                .buffered
                .pop_first()
                .expect("reorder buffer must be non-empty");
            Some((self.normalize(ts), ready))
        } else {
            None
        }
    }

    fn drain_remaining(&mut self) -> Vec<(i64, T)> {
        let mut out = Vec::with_capacity(self.buffered.len());
        while let Some(((ts, _), frame)) = self.buffered.pop_first() {
            out.push((self.normalize(ts), frame));
        }
        out
    }
}

#[derive(Debug)]
pub(crate) enum VideoEvent {
    Frame(VideoFrame),
    End,
    Error(String),
}

#[derive(Debug)]
pub(crate) enum AudioEvent {
    Samples(std::sync::Arc<[f32]>),
    End,
}

use crate::container::{DemuxedChunk, MediaDemuxer};

pub(crate) struct MediaDecoder {
    pub video: Receiver<VideoEvent>,
    pub audio: Receiver<AudioEvent>,
    video_sender: Sender<VideoEvent>,
    audio_sender: Sender<AudioEvent>,
    demuxer: MediaDemuxer,
    video_decoder: VideoDecoder,
    audio_decoder: Option<AudioDecoder>,
    pending: Option<DemuxedChunk>,
    flushing: bool,
    failed: bool,
    video_reorder: FrameReorderBuffer<VideoFrame>,
    audio_enabled: bool,
}

impl MediaDecoder {
    pub(crate) fn duration(&self) -> Option<std::time::Duration> {
        self.demuxer.duration()
    }

    pub fn new(media: &EncodedMedia, settings: DecodeSettings) -> Result<Self, CodecError> {
        Self::new_inner(media, settings, true)
    }

    pub fn new_video_only(media: &EncodedMedia, settings: DecodeSettings) -> Result<Self, CodecError> {
        Self::new_inner(media, settings, false)
    }

    fn new_inner(media: &EncodedMedia, settings: DecodeSettings, audio_enabled: bool) -> Result<Self, CodecError> {
        let mut demuxer = MediaDemuxer::new(media.bytes.clone(), &media.extension)
            .map_err(|e| CodecError::Operation(e.to_string()))?;
        demuxer.video_config.software = settings;
        let mut video_decoder = VideoDecoder::new()?;
        video_decoder.configure(demuxer.video_config.clone())?;
        let audio_decoder = if let Some(config) = demuxer.audio_config.as_ref().filter(|_| audio_enabled) {
            let mut decoder = AudioDecoder::new()?;
            decoder.configure(config.clone())?;
            Some(decoder)
        } else {
            None
        };
        let (video_sender, video) = unbounded();
        let (audio_sender, audio) = unbounded();
        let video_reorder_depth = demuxer.video_reorder_depth();
        Ok(Self {
            video,
            audio,
            video_sender,
            audio_sender,
            demuxer,
            video_decoder,
            audio_decoder,
            pending: None,
            flushing: false,
            failed: false,
            video_reorder: FrameReorderBuffer::new(video_reorder_depth),
            audio_enabled,
        })
    }

    /// Nonblocking. Queue limits bound decode-ahead even while playback is paused.
    pub fn poll(&mut self) {
        if self.failed {
            return;
        }

        if let Err(error) = self.pump() {
            self.failed = true;
            self.video_decoder.close();
            if let Some(decoder) = self.audio_decoder.as_mut() {
                decoder.close();
            }
            let _ = self.video_sender.send(VideoEvent::Error(error.to_string()));
            let _ = self.audio_sender.send(AudioEvent::End);
        }
    }

    fn pump(&mut self) -> Result<(), CodecError> {
        while self.video.len() < VIDEO_QUEUE_LIMIT {
            let Some(event) = self.video_decoder.poll() else {
                break;
            };

            match event {
                DecoderEvent::Output(frame) => {
                    if let Some((timestamp, mut ready)) =
                        self.video_reorder.push(frame.timestamp, frame)
                    {
                        ready.timestamp = timestamp;
                        let _ = self.video_sender.send(VideoEvent::Frame(ready));
                    }
                }
                DecoderEvent::Flushed(_) => {
                    for (timestamp, mut ready) in self.video_reorder.drain_remaining() {
                        ready.timestamp = timestamp;
                        let _ = self.video_sender.send(VideoEvent::Frame(ready));
                    }
                    let _ = self.video_sender.send(VideoEvent::End);
                }
                DecoderEvent::Error(e) => return Err(e),
            }
        }

        let audio_limit = if self.video_reorder.has_emitted() {
            AUDIO_QUEUE_LIMIT
        } else {
            STARTUP_AUDIO_QUEUE_LIMIT
        };

        while self.audio.len() < audio_limit {
            let Some(event) = self.audio_decoder.as_mut().and_then(|d| d.poll()) else {
                break;
            };
            match event {
                DecoderEvent::Output(data) => {
                    let expected = self.demuxer.audio_config.as_ref().ok_or_else(|| {
                        CodecError::Operation(
                            "unexpected audio output without an audio track".into(),
                        )
                    })?;
                    if data.sample_rate != expected.sample_rate
                        || data.number_of_channels != expected.number_of_channels
                    {
                        return Err(CodecError::Operation(
                            "decoded audio format changed during playback".into(),
                        ));
                    }
                    let _ = self.audio_sender.send(AudioEvent::Samples(data.samples));
                }
                DecoderEvent::Flushed(_) => {
                    let _ = self.audio_sender.send(AudioEvent::End);
                }
                DecoderEvent::Error(e) => return Err(e),
            }
        }

        if self.flushing {
            return Ok(());
        }

        // Keep demux work bounded per ECS update as well as decoder queue size.
        for _ in 0..128 {
            if self.pending.is_none() {
                self.pending = self
                    .demuxer
                    .next_chunk()
                    .map_err(|e| CodecError::Operation(e.to_string()))?;
            }

            let Some(chunk) = self.pending.as_ref() else {
                self.video_decoder.flush()?;
                if let Some(decoder) = self.audio_decoder.as_mut() {
                    decoder.flush()?;
                } else {
                    let _ = self.audio_sender.send(AudioEvent::End);
                }
                self.flushing = true;
                return Ok(());
            };

            let full = match chunk {
                DemuxedChunk::Video(_) => {
                    self.video.len()
                        + self.video_reorder.len()
                        + self.video_decoder.pending_output()
                        + self.video_decoder.decode_queue_size()
                        >= VIDEO_QUEUE_LIMIT + self.video_reorder.depth()
                }
                DemuxedChunk::Audio(_) if !self.audio_enabled => false,
                DemuxedChunk::Audio(_) => {
                    let decoder = self
                        .audio_decoder
                        .as_ref()
                        .ok_or_else(|| CodecError::Operation("unexpected audio packet".into()))?;
                    self.audio.len() + decoder.pending_output() + decoder.decode_queue_size()
                        >= audio_limit
                }
            };

            if full {
                return Ok(());
            }

            match self.pending.take().expect("pending chunk was inspected") {
                DemuxedChunk::Video(chunk) => self.video_decoder.decode(chunk)?,
                DemuxedChunk::Audio(chunk) => {
                    if self.audio_enabled {
                        self.audio_decoder.as_mut()
                            .ok_or_else(|| CodecError::Operation("unexpected audio packet".into()))?
                            .decode(chunk)?;
                    }
                }
            }
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reorders_b_pyramid_frames_and_normalizes_from_minimum_pts() {
        // Simulates a 29.97fps H.264 B-pyramid decode-order stream with CTTS shift (+66_733 us):
        // decode order: I(0), P(4), B(2), B(1), B(3), P(8), B(6), B(5), B(7)
        let input = [
            (66_733, "f0"),
            (200_200, "f4"),
            (133_467, "f2"),
            (100_100, "f1"),
            (166_833, "f3"),
            (333_667, "f8"),
            (266_933, "f6"),
            (233_567, "f5"),
            (300_300, "f7"),
        ];
        let mut reorder = FrameReorderBuffer::new(2);
        let mut emitted = Vec::new();
        for (ts, label) in input {
            if let Some(item) = reorder.push(ts, label) {
                emitted.push(item);
            }
        }
        assert_eq!(reorder.len(), 2);
        emitted.extend(reorder.drain_remaining());
        assert_eq!(reorder.len(), 0);
        assert_eq!(
            emitted,
            vec![
                (0, "f0"),
                (33_367, "f1"),
                (66_734, "f2"),
                (100_100, "f3"),
                (133_467, "f4"),
                (166_834, "f5"),
                (200_200, "f6"),
                (233_567, "f7"),
                (266_934, "f8"),
            ]
        );
    }

    #[test]
    fn zero_depth_passes_through_without_buffering() {
        let mut reorder = FrameReorderBuffer::new(0);
        assert_eq!(reorder.push(1_000, "a"), Some((0, "a")));
        assert_eq!(reorder.push(41_000, "b"), Some((40_000, "b")));
        assert_eq!(reorder.len(), 0);
        assert!(reorder.drain_remaining().is_empty());
    }

    #[test]
    fn short_stream_drains_cleanly_on_flush() {
        let mut reorder = FrameReorderBuffer::new(4);
        assert_eq!(reorder.push(80_000, "b"), None);
        assert_eq!(reorder.push(40_000, "a"), None);
        assert_eq!(reorder.drain_remaining(), vec![(0, "a"), (40_000, "b")]);
    }
}
