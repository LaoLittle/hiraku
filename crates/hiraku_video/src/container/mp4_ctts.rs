//! ISO-BMFF (`mp4`/`mov`/`m4v`) composition-time (`ctts` / `trun`) parser.
//!
//! Symphonia's ISO-BMFF demuxer ignores `ctts` and fragmented `trun` sample
//! composition time offsets, so its reported `packet.pts` is actually DTS.
//! This module extracts the video track's per-sample composition offsets and
//! computes the exact presentation reorder lag needed to emit frames in
//! monotonic PTS order.

/// Maximum DPB reorder depth allowed by H.264 / HEVC (`MaxDpbFrames`).
pub(crate) const MAX_REORDER_DEPTH: usize = 16;

/// Upper bound on sample count for exact lag calculation so malformed files
/// cannot trigger unbounded allocations.
const MAX_EXACT_LAG_SAMPLES: usize = 500_000;

/// Streaming run-length cursor over an MP4 video track's composition offsets.
#[derive(Debug, Clone)]
pub(crate) struct Mp4CompositionTimeline {
    runs: Vec<(u32, i64)>,
    run_index: usize,
    run_remaining: u32,
    reorder_depth: usize,
}

impl Mp4CompositionTimeline {
    pub(crate) fn reorder_depth(&self) -> usize {
        self.reorder_depth
    }

    pub(crate) fn next_offset(&mut self) -> i64 {
        while self.run_remaining == 0 {
            let Some(&(count, _)) = self.runs.get(self.run_index) else {
                return 0;
            };
            self.run_index += 1;
            if count > 0 {
                self.run_remaining = count;
                break;
            }
        }
        self.run_remaining -= 1;
        self.runs[self.run_index - 1].1
    }
}

/// Extract the video track's composition-time timeline from an ISO-BMFF byte
/// buffer. Returns `None` when no `ctts` or fragmented `trun` composition time
/// offsets are present for `video_track_id`.
pub(crate) fn extract_video_composition_timeline(
    bytes: &[u8],
    video_track_id: u32,
) -> Option<Mp4CompositionTimeline> {
    let mut state = ParseState {
        video_track_id,
        trex_default_duration: None,
        stts_runs: Vec::new(),
        ctts_runs: Vec::new(),
        has_composition_offsets: false,
    };

    for atom in BoxIter::new(bytes) {
        match &atom.kind {
            b"moov" => parse_moov(atom.payload, &mut state),
            b"moof" => parse_moof(atom.payload, &mut state),
            _ => {}
        }
    }

    if !state.has_composition_offsets || state.ctts_runs.is_empty() {
        return None;
    }

    let reorder_depth = compute_reorder_depth(&state.stts_runs, &state.ctts_runs);
    Some(Mp4CompositionTimeline {
        runs: state.ctts_runs,
        run_index: 0,
        run_remaining: 0,
        reorder_depth,
    })
}

struct ParseState {
    video_track_id: u32,
    trex_default_duration: Option<u32>,
    stts_runs: Vec<(u32, u32)>,
    ctts_runs: Vec<(u32, i64)>,
    has_composition_offsets: bool,
}

fn push_run<T: PartialEq>(runs: &mut Vec<(u32, T)>, count: u32, value: T) {
    if count == 0 {
        return;
    }
    if let Some((last_count, last_value)) = runs.last_mut()
        && *last_value == value
        && let Some(merged) = last_count.checked_add(count)
    {
        *last_count = merged;
        return;
    }
    runs.push((count, value));
}

fn parse_moov(payload: &[u8], state: &mut ParseState) {
    for atom in BoxIter::new(payload) {
        match &atom.kind {
            b"trak" => parse_trak(atom.payload, state),
            b"mvex" => parse_mvex(atom.payload, state),
            _ => {}
        }
    }
}

fn parse_mvex(payload: &[u8], state: &mut ParseState) {
    for atom in BoxIter::new(payload) {
        if &atom.kind == b"trex"
            && atom.payload.len() >= 16
            && read_u32(atom.payload, 4) == Some(state.video_track_id)
        {
            state.trex_default_duration = read_u32(atom.payload, 12);
        }
    }
}

fn parse_trak(payload: &[u8], state: &mut ParseState) {
    let mut track_id = None;
    let mut mdia_payload = None;

    for atom in BoxIter::new(payload) {
        match &atom.kind {
            b"tkhd" => track_id = parse_tkhd_track_id(atom.payload),
            b"mdia" => mdia_payload = Some(atom.payload),
            _ => {}
        }
    }

    if track_id != Some(state.video_track_id) {
        return;
    }
    let Some(mdia) = mdia_payload else {
        return;
    };

    for atom in BoxIter::new(mdia) {
        if &atom.kind != b"minf" {
            continue;
        }
        for minf_child in BoxIter::new(atom.payload) {
            if &minf_child.kind != b"stbl" {
                continue;
            }
            parse_stbl(minf_child.payload, state);
        }
    }
}

fn parse_tkhd_track_id(payload: &[u8]) -> Option<u32> {
    let version = *payload.first()?;
    let offset = match version {
        0 => 12,
        1 => 20,
        _ => return None,
    };
    read_u32(payload, offset)
}

fn parse_stbl(payload: &[u8], state: &mut ParseState) {
    for atom in BoxIter::new(payload) {
        match &atom.kind {
            b"stts" => parse_stts(atom.payload, &mut state.stts_runs),
            b"ctts" => {
                if parse_ctts(atom.payload, &mut state.ctts_runs) {
                    state.has_composition_offsets = true;
                }
            }
            _ => {}
        }
    }
    // If `moov` has initial samples in `stts` without a `ctts` box (or with
    // fewer `ctts` samples than `stts`), zero-pad so any subsequent `moof/trun`
    // fragment offsets stay aligned with their true sample indices.
    let stts_total = run_sample_total(&state.stts_runs);
    let ctts_total = run_sample_total(&state.ctts_runs);
    if stts_total > ctts_total {
        let mut remaining = stts_total - ctts_total;
        while remaining > 0 {
            let chunk = remaining.min(u64::from(u32::MAX)) as u32;
            push_run(&mut state.ctts_runs, chunk, 0);
            remaining -= u64::from(chunk);
        }
    }
}

fn run_sample_total<T>(runs: &[(u32, T)]) -> u64 {
    runs.iter()
        .fold(0u64, |acc, &(count, _)| acc.saturating_add(u64::from(count)))
}

fn parse_stts(payload: &[u8], runs: &mut Vec<(u32, u32)>) {
    let Some(entry_count) = read_u32(payload, 4) else {
        return;
    };
    let available = payload.len().saturating_sub(8) / 8;
    let count = (entry_count as usize).min(available);
    runs.reserve(count);
    for i in 0..count {
        let base = 8 + i * 8;
        let sample_count = read_u32(payload, base).unwrap_or(0);
        let sample_delta = read_u32(payload, base + 4).unwrap_or(0);
        push_run(runs, sample_count, sample_delta);
    }
}

fn parse_ctts(payload: &[u8], runs: &mut Vec<(u32, i64)>) -> bool {
    let Some(&version) = payload.first() else {
        return false;
    };
    let Some(entry_count) = read_u32(payload, 4) else {
        return false;
    };
    let available = payload.len().saturating_sub(8) / 8;
    let count = (entry_count as usize).min(available);
    runs.reserve(count);
    let mut parsed_any = false;
    for i in 0..count {
        let base = 8 + i * 8;
        let sample_count = read_u32(payload, base).unwrap_or(0);
        let raw_offset = read_u32(payload, base + 4).unwrap_or(0);
        let offset = if version == 0 {
            i64::from(raw_offset)
        } else {
            i64::from(raw_offset as i32)
        };
        if sample_count > 0 {
            parsed_any = true;
        }
        push_run(runs, sample_count, offset);
    }
    parsed_any
}

fn parse_moof(payload: &[u8], state: &mut ParseState) {
    for atom in BoxIter::new(payload) {
        if &atom.kind == b"traf" {
            parse_traf(atom.payload, state);
        }
    }
}

fn parse_traf(payload: &[u8], state: &mut ParseState) {
    let mut track_id = None;
    let mut tfhd_default_duration = None;
    let mut truns = Vec::new();

    for atom in BoxIter::new(payload) {
        match &atom.kind {
            b"tfhd" => {
                if let Some((tid, default_dur)) = parse_tfhd(atom.payload) {
                    track_id = Some(tid);
                    tfhd_default_duration = default_dur;
                }
            }
            b"trun" => truns.push(atom.payload),
            _ => {}
        }
    }

    if track_id != Some(state.video_track_id) {
        return;
    }

    let fallback_dur = tfhd_default_duration
        .or(state.trex_default_duration)
        .unwrap_or(1);

    for trun in truns {
        parse_trun(trun, fallback_dur, state);
    }
}

fn parse_tfhd(payload: &[u8]) -> Option<(u32, Option<u32>)> {
    if payload.len() < 8 {
        return None;
    }
    let flags = u32::from_be_bytes([0, payload[1], payload[2], payload[3]]);
    let track_id = read_u32(payload, 4)?;
    let mut pos = 8usize;
    if flags & 0x000001 != 0 {
        pos += 8; // base-data-offset
    }
    if flags & 0x000002 != 0 {
        pos += 4; // sample-description-index
    }
    let default_sample_duration = if flags & 0x000008 != 0 {
        read_u32(payload, pos)
    } else {
        None
    };
    Some((track_id, default_sample_duration))
}

fn parse_trun(payload: &[u8], fallback_dur: u32, state: &mut ParseState) {
    if payload.len() < 8 {
        return;
    }
    let version = payload[0];
    let flags = u32::from_be_bytes([0, payload[1], payload[2], payload[3]]);
    let Some(sample_count) = read_u32(payload, 4) else {
        return;
    };

    let mut pos = 8usize;
    if flags & 0x000001 != 0 {
        pos += 4; // data-offset
    }
    if flags & 0x000004 != 0 {
        pos += 4; // first-sample-flags
    }

    let has_dur = flags & 0x000100 != 0;
    let has_size = flags & 0x000200 != 0;
    let has_flags = flags & 0x000400 != 0;
    let has_cts = flags & 0x000800 != 0;
    let entry_size = (usize::from(has_dur)
        + usize::from(has_size)
        + usize::from(has_flags)
        + usize::from(has_cts))
        * 4;

    if pos > payload.len() {
        return;
    }
    let max_entries = if entry_size == 0 {
        sample_count as usize
    } else {
        (sample_count as usize).min((payload.len() - pos) / entry_size)
    };
    if max_entries == 0 {
        return;
    }
    if has_cts {
        state.has_composition_offsets = true;
    }

    if !has_dur && !has_cts {
        push_run(&mut state.stts_runs, max_entries as u32, fallback_dur);
        push_run(&mut state.ctts_runs, max_entries as u32, 0);
        return;
    }

    for _ in 0..max_entries {
        let dur = if has_dur {
            let v = read_u32(payload, pos).unwrap_or(fallback_dur);
            pos += 4;
            v
        } else {
            fallback_dur
        };
        if has_size {
            pos += 4;
        }
        if has_flags {
            pos += 4;
        }
        let cts = if has_cts {
            let raw = read_u32(payload, pos).unwrap_or(0);
            pos += 4;
            if version == 0 {
                i64::from(raw)
            } else {
                i64::from(raw as i32)
            }
        } else {
            0
        };
        push_run(&mut state.stts_runs, 1, dur);
        push_run(&mut state.ctts_runs, 1, cts);
    }
}

/// Compute the exact presentation reorder lag `L = max_j (j - rank(j))`.
///
/// With a min-PTS buffer holding `L` frames, every frame of presentation rank
/// `r` is guaranteed to have arrived by decode index `r + L`, so popping the
/// minimum whenever `buffer.len() > L` emits the entire stream in strictly
/// sorted presentation order.
fn compute_reorder_depth(stts_runs: &[(u32, u32)], ctts_runs: &[(u32, i64)]) -> usize {
    // Fast path: if all composition offsets are identical, PTS is a constant
    // shift of monotonic DTS and no reordering occurs.
    if let Some(&(_, first_offset)) = ctts_runs.first()
        && ctts_runs.iter().all(|&(_, off)| off == first_offset)
    {
        return 0;
    }

    let ctts_total: usize = ctts_runs
        .iter()
        .try_fold(0usize, |acc, &(c, _)| acc.checked_add(c as usize))
        .unwrap_or(usize::MAX);
    let stts_total: usize = stts_runs
        .iter()
        .try_fold(0usize, |acc, &(c, _)| acc.checked_add(c as usize))
        .unwrap_or(usize::MAX);
    let total = ctts_total.max(stts_total);
    if total <= 1 {
        return 0;
    }
    if total > MAX_EXACT_LAG_SAMPLES {
        return MAX_REORDER_DEPTH;
    }

    let mut stts_idx = 0usize;
    let mut stts_rem = 0u32;
    let mut last_dur = 1u32;
    let mut next_dur = || -> u32 {
        while stts_rem == 0 {
            let Some(&(count, dur)) = stts_runs.get(stts_idx) else {
                return last_dur;
            };
            stts_idx += 1;
            if count > 0 {
                stts_rem = count;
                last_dur = dur;
                break;
            }
        }
        stts_rem -= 1;
        last_dur
    };

    let mut ctts_idx = 0usize;
    let mut ctts_rem = 0u32;
    let mut cur_off = 0i64;
    let mut next_off = || -> i64 {
        while ctts_rem == 0 {
            let Some(&(count, off)) = ctts_runs.get(ctts_idx) else {
                return 0;
            };
            ctts_idx += 1;
            if count > 0 {
                ctts_rem = count;
                cur_off = off;
                break;
            }
        }
        ctts_rem -= 1;
        cur_off
    };

    let mut pts_entries: Vec<(i128, usize)> = Vec::with_capacity(total);
    let mut dts: i128 = 0;
    let mut prev_pts = i128::MIN;
    let mut out_of_order = false;

    for j in 0..total {
        let off = next_off();
        let pts = dts + i128::from(off);
        if pts < prev_pts {
            out_of_order = true;
        }
        prev_pts = pts;
        pts_entries.push((pts, j));
        dts += i128::from(next_dur());
    }

    if !out_of_order {
        return 0;
    }

    pts_entries.sort_unstable();
    pts_entries
        .iter()
        .enumerate()
        .map(|(rank, &(_, decode_index))| decode_index.saturating_sub(rank))
        .max()
        .unwrap_or(0)
        .min(MAX_REORDER_DEPTH)
}

struct Mp4Box<'a> {
    kind: [u8; 4],
    payload: &'a [u8],
}

struct BoxIter<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BoxIter<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }
}

impl<'a> Iterator for BoxIter<'a> {
    type Item = Mp4Box<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.pos + 8 > self.data.len() {
            return None;
        }
        let raw_size = read_u32(self.data, self.pos)?;
        let kind: [u8; 4] = self.data[self.pos + 4..self.pos + 8].try_into().ok()?;

        let (total_size, mut header_len) = match raw_size {
            0 => (self.data.len() - self.pos, 8usize),
            1 => {
                if self.pos + 16 > self.data.len() {
                    return None;
                }
                let large = u64::from_be_bytes(
                    self.data[self.pos + 8..self.pos + 16].try_into().ok()?,
                );
                (usize::try_from(large).ok()?, 16usize)
            }
            n => (n as usize, 8usize),
        };

        if &kind == b"uuid" {
            header_len += 16;
        }
        if total_size < header_len || self.pos.checked_add(total_size)? > self.data.len() {
            self.pos = self.data.len();
            return None;
        }

        let payload = &self.data[self.pos + header_len..self.pos + total_size];
        self.pos += total_size;
        Some(Mp4Box { kind, payload })
    }
}

fn read_u32(bytes: &[u8], offset: usize) -> Option<u32> {
    let slice = bytes.get(offset..offset + 4)?;
    Some(u32::from_be_bytes(slice.try_into().ok()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn atom(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut bytes = ((data.len() + 8) as u32).to_be_bytes().to_vec();
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(data);
        bytes
    }

    fn words(values: &[u32]) -> Vec<u8> {
        values.iter().flat_map(|v| v.to_be_bytes()).collect()
    }

    #[test]
    fn computes_exact_reorder_depth_for_b_pyramid() {
        // I(0), P(4), B(2), B(1), B(3), P(8), B(6), B(5), B(7)
        // DTS = 0, 1001, 2002, ...; CTTS offsets = 2002, 5005, 2002, 0, 1001, ...
        let stts = vec![(9, 1001)];
        let ctts = vec![
            (1, 2002),
            (1, 5005),
            (1, 2002),
            (1, 0),
            (1, 1001),
            (1, 5005),
            (1, 2002),
            (1, 0),
            (1, 1001),
        ];
        assert_eq!(compute_reorder_depth(&stts, &ctts), 2);
    }

    #[test]
    fn constant_ctts_needs_zero_reorder_depth() {
        let stts = vec![(10, 1000)];
        let ctts = vec![(10, 2000)];
        assert_eq!(compute_reorder_depth(&stts, &ctts), 0);
    }

    #[test]
    fn parses_ctts_v1_signed_offsets_and_trun_fragments() {
        // Build a minimal moov (track 2) with negative v1 ctts and a moof/traf/trun
        let mut tkhd = vec![0u8; 24];
        tkhd[0] = 0; // version 0
        tkhd[12..16].copy_from_slice(&2u32.to_be_bytes());
        let stts = atom(b"stts", &words(&[0, 1, 3, 1000]));
        let mut ctts_body = words(&[0x0100_0000, 3]); // version 1, 3 entries
        for &(count, off) in &[(1u32, 0i32), (1, 1000), (1, -1000)] {
            ctts_body.extend_from_slice(&count.to_be_bytes());
            ctts_body.extend_from_slice(&off.to_be_bytes());
        }
        let stbl = atom(b"stbl", &[stts, atom(b"ctts", &ctts_body)].concat());
        let trak = atom(
            b"trak",
            &[atom(b"tkhd", &tkhd), atom(b"mdia", &atom(b"minf", &stbl))].concat(),
        );
        let moov = atom(b"moov", &trak);

        // Fragment with trun v1 (flags = duration | cts = 0x000900)
        let tfhd = atom(b"tfhd", &words(&[0, 2]));
        let mut trun_body = words(&[0x0100_0900, 2]);
        // sample 3: dur 1000, cts +1000; sample 4: dur 1000, cts -1000
        trun_body.extend_from_slice(&1000u32.to_be_bytes());
        trun_body.extend_from_slice(&1000i32.to_be_bytes());
        trun_body.extend_from_slice(&1000u32.to_be_bytes());
        trun_body.extend_from_slice(&(-1000i32).to_be_bytes());
        let traf = atom(b"traf", &[tfhd, atom(b"trun", &trun_body)].concat());
        let moof = atom(b"moof", &traf);

        let file = [moov, moof].concat();
        let mut timeline =
            extract_video_composition_timeline(&file, 2).expect("ctts+trun timeline");
        assert_eq!(timeline.reorder_depth(), 1);
        let offsets: Vec<i64> = (0..6).map(|_| timeline.next_offset()).collect();
        assert_eq!(offsets, vec![0, 1000, -1000, 1000, -1000, 0]);
    }

    #[test]
    fn hybrid_moov_without_ctts_pads_initial_samples_before_trun_offsets() {
        let mut tkhd = vec![0u8; 24];
        tkhd[12..16].copy_from_slice(&1u32.to_be_bytes());
        // 2 initial samples in moov without ctts
        let stts = atom(b"stts", &words(&[0, 1, 2, 1000]));
        let stbl = atom(b"stbl", &stts);
        let trak = atom(
            b"trak",
            &[atom(b"tkhd", &tkhd), atom(b"mdia", &atom(b"minf", &stbl))].concat(),
        );
        let moov = atom(b"moov", &trak);

        // Fragment with 2 samples carrying composition offsets +1000, -1000
        let tfhd = atom(b"tfhd", &words(&[0, 1]));
        let mut trun_body = words(&[0x0100_0900, 2]);
        trun_body.extend_from_slice(&1000u32.to_be_bytes());
        trun_body.extend_from_slice(&1000i32.to_be_bytes());
        trun_body.extend_from_slice(&1000u32.to_be_bytes());
        trun_body.extend_from_slice(&(-1000i32).to_be_bytes());
        let traf = atom(b"traf", &[tfhd, atom(b"trun", &trun_body)].concat());
        let moof = atom(b"moof", &traf);

        let file = [moov, moof].concat();
        let mut timeline =
            extract_video_composition_timeline(&file, 1).expect("hybrid moov+moof timeline");
        assert_eq!(timeline.reorder_depth(), 1);
        let offsets: Vec<i64> = (0..5).map(|_| timeline.next_offset()).collect();
        assert_eq!(offsets, vec![0, 0, 1000, -1000, 0]);
    }
}
