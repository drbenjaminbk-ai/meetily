//! Who speaks when: the logic of speaker separation, without models or I/O.
//!
//! Two neural models do the listening (see `diarization.rs`): one marks up to three
//! local voices in every 10-second window, the other turns a piece of speech into a
//! voice print. This module prepares their input and groups the voice prints.
//!
//! Only `std` is used here, so the tests run with plain `rustc --test`.

use std::collections::HashMap;

pub const SAMPLE_RATE: usize = 16_000;
/// Input of the segmentation model: 10 seconds.
pub const WINDOW: usize = 160_000;
const WINDOW_STEP: usize = 80_000;
/// Samples per output frame of the segmentation model.
const FRAME: usize = 270;
/// Longest piece that gets one voice print. Long pieces hide missed speaker changes.
const MAX_PIECE_SECONDS: f64 = 3.0;
/// Pieces shorter than this do not take part in finding the voices.
const MIN_CLUSTER_PIECE_SECONDS: f64 = 1.5;
/// A voice needs this much speech, otherwise it is noise or a laugh.
const MIN_SPEAKER_SECONDS: f64 = 10.0;
const MIN_SPEAKER_SHARE: f64 = 0.015;
/// Tuned on real calls with a separate track per participant.
const PIECE_DISTANCE: f32 = 0.5;
const SAME_SPEAKER_SIMILARITY: f32 = 0.7;
/// Shorter interjections stay inside the phrase of the main speaker.
const MIN_TURN_SECONDS: f64 = 1.0;
const MAX_TURN_GAP_SECONDS: f64 = 1.0;

pub const MEL_BINS: usize = 80;
const FFT: usize = 512;
const FBANK_FRAME: usize = 400;
const FBANK_STEP: usize = 160;

/// Start samples of the overlapping windows that cover the recording.
pub fn window_starts(samples: usize) -> Vec<usize> {
    let count = samples.saturating_sub(WINDOW).div_ceil(WINDOW_STEP) + 1;
    (0..count).map(|i| i * WINDOW_STEP).collect()
}

/// Output class of the segmentation model as a bit mask of up to three local voices.
pub fn class_to_voices(class: usize) -> u8 {
    [0b000, 0b001, 0b010, 0b100, 0b011, 0b101, 0b110]
        .get(class)
        .copied()
        .unwrap_or(0)
}

/// Speech of one local voice (or one overlap of voices), in samples.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Piece {
    pub start: usize,
    pub end: usize,
}

impl Piece {
    pub fn seconds(&self) -> f64 {
        (self.end - self.start) as f64 / SAMPLE_RATE as f64
    }
}

/// Cut the recording into pieces with one voice each. `windows` holds the voices of every frame.
pub fn find_pieces(samples: usize, windows: &[Vec<u8>]) -> Vec<Piece> {
    if windows.is_empty() || windows[0].is_empty() {
        return Vec::new();
    }
    let frames = samples / FRAME;
    // Take every moment from the window where it is closest to the middle.
    let voices_at = |frame: usize| -> (usize, u8) {
        let position = frame * FRAME;
        let window = ((position.saturating_sub(WINDOW / 2) + WINDOW_STEP / 2) / WINDOW_STEP)
            .min(windows.len() - 1);
        let offset = (position.saturating_sub(window * WINDOW_STEP) + FRAME / 2) / FRAME;
        let row = &windows[window];
        (window, row.get(offset).or(row.last()).copied().unwrap_or(0))
    };

    let mut pieces = Vec::new();
    let mut start = 0;
    while start < frames {
        let current = voices_at(start);
        let mut end = start + 1;
        while end < frames && voices_at(end) == current {
            end += 1;
        }
        if current.1 != 0 {
            let seconds = ((end - start) * FRAME) as f64 / SAMPLE_RATE as f64;
            let parts = (seconds / MAX_PIECE_SECONDS).ceil().max(1.0) as usize;
            for part in 0..parts {
                let from = start + (end - start) * part / parts;
                let to = start + (end - start) * (part + 1) / parts;
                if to > from {
                    pieces.push(Piece { start: from * FRAME, end: to * FRAME });
                }
            }
        }
        start = end;
    }
    pieces
}

/// Computes the input of the voice print model: Kaldi log-mel features, 80 bins.
pub struct Fbank {
    window: Vec<f32>,
    /// First FFT bin and weights of every mel filter.
    filters: Vec<(usize, Vec<f32>)>,
    twiddles: Vec<(f32, f32)>,
}

impl Default for Fbank {
    fn default() -> Self {
        Self::new()
    }
}

impl Fbank {
    pub fn new() -> Self {
        let pi = std::f64::consts::PI;
        let window = (0..FBANK_FRAME)
            .map(|i| {
                let hann = 0.5 - 0.5 * (2.0 * pi * i as f64 / (FBANK_FRAME - 1) as f64).cos();
                hann.powf(0.85) as f32
            })
            .collect();
        let mel = |hz: f64| 1127.0 * (1.0 + hz / 700.0).ln();
        let low = mel(20.0);
        let step = (mel(SAMPLE_RATE as f64 / 2.0) - low) / (MEL_BINS + 1) as f64;
        let filters = (0..MEL_BINS)
            .map(|bin| {
                let left = low + bin as f64 * step;
                let (center, right) = (left + step, left + 2.0 * step);
                let mut first = 0;
                let mut weights = Vec::new();
                for i in 0..FFT / 2 {
                    let m = mel(i as f64 * SAMPLE_RATE as f64 / FFT as f64);
                    if m > left && m < right {
                        if weights.is_empty() {
                            first = i;
                        }
                        let weight = if m <= center { (m - left) / step } else { (right - m) / step };
                        weights.push(weight as f32);
                    }
                }
                (first, weights)
            })
            .collect();
        let twiddles = (0..FFT / 2)
            .map(|i| {
                let angle = -2.0 * pi * i as f64 / FFT as f64;
                (angle.cos() as f32, angle.sin() as f32)
            })
            .collect();
        Self { window, filters, twiddles }
    }

    /// Features, `MEL_BINS` values per frame, with the mean of every bin removed.
    pub fn compute(&self, samples: &[f32]) -> Vec<f32> {
        let mut padded;
        let samples = if samples.len() < FBANK_FRAME {
            padded = samples.to_vec();
            padded.resize(FBANK_FRAME, 0.0);
            &padded[..]
        } else {
            samples
        };
        let frames = 1 + (samples.len() - FBANK_FRAME) / FBANK_STEP;
        let mut features = Vec::with_capacity(frames * MEL_BINS);
        for frame in 0..frames {
            let source = &samples[frame * FBANK_STEP..][..FBANK_FRAME];
            let mean = source.iter().sum::<f32>() / FBANK_FRAME as f32;
            let mut re = [0.0f32; FFT];
            let mut im = [0.0f32; FFT];
            for i in 0..FBANK_FRAME {
                let previous = source[i.saturating_sub(1)] - mean;
                re[i] = (source[i] - mean - 0.97 * previous) * self.window[i];
            }
            self.fft(&mut re, &mut im);
            for (first, weights) in &self.filters {
                let energy: f32 = weights
                    .iter()
                    .enumerate()
                    .map(|(i, w)| w * (re[first + i].powi(2) + im[first + i].powi(2)))
                    .sum();
                features.push(energy.max(f32::EPSILON).ln());
            }
        }
        for bin in 0..MEL_BINS {
            let mean = features.iter().skip(bin).step_by(MEL_BINS).sum::<f32>() / frames as f32;
            features.iter_mut().skip(bin).step_by(MEL_BINS).for_each(|v| *v -= mean);
        }
        features
    }

    /// In-place radix-2 FFT.
    fn fft(&self, re: &mut [f32; FFT], im: &mut [f32; FFT]) {
        let bits = FFT.trailing_zeros();
        for i in 0..FFT {
            let j = i.reverse_bits() >> (usize::BITS - bits);
            if i < j {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut size = 2;
        while size <= FFT {
            let half = size / 2;
            for block in (0..FFT).step_by(size) {
                for k in 0..half {
                    let (wr, wi) = self.twiddles[k * (FFT / size)];
                    let (a, b) = (block + k, block + k + half);
                    let tr = re[b] * wr - im[b] * wi;
                    let ti = re[b] * wi + im[b] * wr;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            size *= 2;
        }
    }
}

fn dot(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

pub fn normalize(vector: &mut [f32]) {
    let length = dot(vector, vector).sqrt();
    if length > 0.0 {
        vector.iter_mut().for_each(|v| *v /= length);
    }
}

/// Average-linkage clustering by cosine distance. Returns the members of every cluster.
fn group_similar(prints: &[&[f32]], max_distance: f32) -> Vec<Vec<usize>> {
    let n = prints.len();
    let mut members: Vec<Vec<usize>> = (0..n).map(|i| vec![i]).collect();
    if n < 2 {
        return members;
    }
    let mut distance = vec![f32::INFINITY; n * n];
    for i in 0..n {
        for j in 0..i {
            let d = 1.0 - dot(prints[i], prints[j]);
            distance[i * n + j] = d;
            distance[j * n + i] = d;
        }
    }
    let closest = |distance: &[f32], i: usize| -> (usize, f32) {
        let mut best = (i, f32::INFINITY);
        for (j, &d) in distance[i * n..(i + 1) * n].iter().enumerate() {
            if d < best.1 {
                best = (j, d);
            }
        }
        best
    };
    let mut nearest: Vec<(usize, f32)> = (0..n).map(|i| closest(&distance, i)).collect();
    loop {
        let (i, (j, d)) = nearest
            .iter()
            .copied()
            .enumerate()
            .min_by(|a, b| a.1 .1.total_cmp(&b.1 .1))
            .expect("at least two prints");
        if d > max_distance || d.is_infinite() {
            break;
        }
        let (size_i, size_j) = (members[i].len() as f32, members[j].len() as f32);
        for k in 0..n {
            let merged = if k == i || k == j || members[k].is_empty() {
                f32::INFINITY
            } else {
                (size_i * distance[i * n + k] + size_j * distance[j * n + k]) / (size_i + size_j)
            };
            distance[i * n + k] = merged;
            distance[k * n + i] = merged;
            distance[j * n + k] = f32::INFINITY;
            distance[k * n + j] = f32::INFINITY;
        }
        let moved = std::mem::take(&mut members[j]);
        members[i].extend(moved);
        nearest[i] = closest(&distance, i);
        nearest[j] = (j, f32::INFINITY);
        for k in 0..n {
            if k == i || members[k].is_empty() {
                continue;
            }
            if nearest[k].0 == i || nearest[k].0 == j {
                nearest[k] = closest(&distance, k);
            } else if distance[k * n + i] < nearest[k].1 {
                nearest[k] = (i, distance[k * n + i]);
            }
        }
    }
    members.retain(|cluster| !cluster.is_empty());
    members
}

/// The voices of the recording as average voice prints.
fn find_voices(prints: &[Vec<f32>], seconds: &[f64], expected: Option<usize>) -> Vec<Vec<f32>> {
    let mut long: Vec<usize> =
        (0..prints.len()).filter(|&i| seconds[i] >= MIN_CLUSTER_PIECE_SECONDS).collect();
    if long.len() < 2 {
        long = (0..prints.len()).collect();
    }
    let long_prints: Vec<&[f32]> = long.iter().map(|&i| &prints[i][..]).collect();
    let total: f64 = long.iter().map(|&i| seconds[i]).sum();

    let mut max_distance = PIECE_DISTANCE;
    let mut voices: Vec<Vec<f32>> = loop {
        let clusters: Vec<(f64, Vec<usize>)> = group_similar(&long_prints, max_distance)
            .into_iter()
            .map(|cluster| {
                let ids: Vec<usize> = cluster.into_iter().map(|i| long[i]).collect();
                (ids.iter().map(|&i| seconds[i]).sum(), ids)
            })
            .collect();
        let largest = clusters.iter().map(|c| c.0).fold(0.0, f64::max);
        let needed = MIN_SPEAKER_SECONDS.max(MIN_SPEAKER_SHARE * total).min(largest);
        let sums: Vec<Vec<f32>> = clusters
            .iter()
            .filter(|(duration, _)| *duration >= needed)
            .map(|(_, ids)| {
                let mut sum = vec![0.0f32; prints[0].len()];
                for &i in ids {
                    sum.iter_mut().zip(&prints[i]).for_each(|(s, v)| *s += v * seconds[i] as f32);
                }
                sum
            })
            .collect();
        // The user knows there are more people: look for smaller differences.
        if expected.is_some_and(|count| sums.len() < count) && max_distance > 0.25 {
            max_distance -= 0.1;
            continue;
        }
        break sums;
    };

    // One person often falls into several clusters (another mood, another microphone distance).
    while voices.len() > 1 {
        let units: Vec<Vec<f32>> = voices
            .iter()
            .map(|voice| {
                let mut unit = voice.clone();
                normalize(&mut unit);
                unit
            })
            .collect();
        let mut best = (0, 0, f32::NEG_INFINITY);
        for i in 0..units.len() {
            for j in i + 1..units.len() {
                let similarity = dot(&units[i], &units[j]);
                if similarity > best.2 {
                    best = (i, j, similarity);
                }
            }
        }
        let done = match expected {
            Some(count) => voices.len() <= count.max(1),
            None => best.2 < SAME_SPEAKER_SIMILARITY,
        };
        if done {
            break;
        }
        let absorbed = voices.remove(best.1);
        voices[best.0].iter_mut().zip(absorbed).for_each(|(v, a)| *v += a);
    }
    voices.iter_mut().for_each(|voice| normalize(voice));
    voices
}

/// Speech of one person, in seconds. Speakers are numbered from 1 in the order they appear.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turn {
    pub start: f64,
    pub end: f64,
    pub speaker: usize,
}

/// Group the pieces by voice. `prints` are normalized voice prints, one per piece.
pub fn find_turns(pieces: &[Piece], prints: &[Vec<f32>], expected: Option<usize>) -> Vec<Turn> {
    if pieces.is_empty() {
        return Vec::new();
    }
    let seconds: Vec<f64> = pieces.iter().map(Piece::seconds).collect();
    let voices = find_voices(prints, &seconds, expected);
    let mut numbers: HashMap<usize, usize> = HashMap::new();
    let mut turns: Vec<Turn> = Vec::new();
    for (piece, print) in pieces.iter().zip(prints) {
        let voice = (0..voices.len())
            .max_by(|&a, &b| dot(print, &voices[a]).total_cmp(&dot(print, &voices[b])))
            .unwrap_or(0);
        let next = numbers.len() + 1;
        let speaker = *numbers.entry(voice).or_insert(next);
        let start = piece.start as f64 / SAMPLE_RATE as f64;
        let end = piece.end as f64 / SAMPLE_RATE as f64;
        match turns.last_mut() {
            Some(last) if last.speaker == speaker && start - last.end <= MAX_TURN_GAP_SECONDS => {
                last.end = end;
            }
            _ => turns.push(Turn { start, end, speaker }),
        }
    }
    turns
}

/// Split a recognized phrase where the speaker changes. The parts cover the whole phrase.
/// Empty only when there are no turns at all.
pub fn split_phrase(start: f64, end: f64, turns: &[Turn]) -> Vec<Turn> {
    fn join(parts: Vec<Turn>) -> Vec<Turn> {
        let mut joined: Vec<Turn> = Vec::new();
        for part in parts {
            match joined.last_mut() {
                Some(last) if last.speaker == part.speaker => last.end = part.end,
                _ => joined.push(part),
            }
        }
        joined
    }

    let heard = join(
        turns
            .iter()
            .filter(|turn| turn.end > start && turn.start < end)
            .map(|turn| Turn { start: turn.start.max(start), end: turn.end.min(end), ..*turn })
            .collect(),
    );
    let mut parts = join(
        heard.iter().copied().filter(|part| part.end - part.start >= MIN_TURN_SECONDS).collect(),
    );
    if parts.is_empty() {
        // Only short replies: the phrase belongs to whoever spoke most.
        let mut totals: HashMap<usize, f64> = HashMap::new();
        for part in &heard {
            *totals.entry(part.speaker).or_default() += part.end - part.start;
        }
        let speaker = totals
            .into_iter()
            .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(&a.0)))
            .map(|(speaker, _)| speaker)
            .or_else(|| {
                let distance = |turn: &Turn| (turn.start - end).max(start - turn.end);
                turns
                    .iter()
                    .min_by(|a, b| distance(a).total_cmp(&distance(b)))
                    .map(|turn| turn.speaker)
            });
        return speaker.map(|speaker| Turn { start, end, speaker }).into_iter().collect();
    }
    for i in 1..parts.len() {
        let border = (parts[i - 1].end + parts[i].start) / 2.0;
        parts[i - 1].end = border;
        parts[i].start = border;
    }
    parts[0].start = start;
    parts.last_mut().expect("not empty").end = end;
    parts
}

/// A phrase with the speaker id stored in the database.
#[derive(Debug, Clone, PartialEq)]
pub struct LabeledPhrase {
    pub start: f64,
    pub end: f64,
    pub speaker: String,
}

fn overlap(a: &LabeledPhrase, start: f64, end: f64) -> f64 {
    (a.end.min(end) - a.start.max(start)).max(0.0)
}

/// Which new speaker each old one became after the voices were separated again.
pub fn match_speakers(old: &[LabeledPhrase], new: &[LabeledPhrase]) -> HashMap<String, String> {
    let mut shared: HashMap<(&str, &str), f64> = HashMap::new();
    for a in old {
        for b in new {
            let seconds = overlap(a, b.start, b.end);
            if seconds > 0.0 {
                *shared.entry((&a.speaker, &b.speaker)).or_default() += seconds;
            }
        }
    }
    let mut pairs: Vec<_> = shared.into_iter().collect();
    pairs.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut matched: HashMap<String, String> = HashMap::new();
    for ((from, to), _) in pairs {
        if !matched.contains_key(from) && !matched.values().any(|taken| taken == to) {
            matched.insert(from.to_string(), to.to_string());
        }
    }
    matched
}

/// Speaker ids look like "system-2": the audio track and the number of the voice in it.
pub fn speaker_id(track: &str, number: usize) -> String {
    format!("{track}-{number}")
}

/// The track of a separated speaker, or `None` for plain roles.
pub fn separated_track(speaker: &str) -> Option<&str> {
    let (track, number) = speaker.rsplit_once('-')?;
    number.parse::<usize>().ok().map(|_| track)
}

/// The separated speaker of `track` that was heard most between `start` and `end`.
pub fn speaker_at(old: &[LabeledPhrase], track: &str, start: f64, end: f64) -> Option<String> {
    let mut heard: HashMap<&str, f64> = HashMap::new();
    for phrase in old.iter().filter(|p| separated_track(&p.speaker) == Some(track)) {
        let seconds = overlap(phrase, start, end);
        if seconds > 0.0 {
            *heard.entry(&phrase.speaker).or_default() += seconds;
        }
    }
    heard
        .into_iter()
        .max_by(|a, b| a.1.total_cmp(&b.1).then(b.0.cmp(a.0)))
        .map(|(speaker, _)| speaker.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(start: f64, end: f64, speaker: usize) -> Turn {
        Turn { start, end, speaker }
    }

    fn phrase(start: f64, end: f64, speaker: &str) -> LabeledPhrase {
        LabeledPhrase { start, end, speaker: speaker.to_string() }
    }

    #[test]
    fn windows_cover_the_recording() {
        assert_eq!(window_starts(0), vec![0]);
        assert_eq!(window_starts(160_000), vec![0]);
        assert_eq!(window_starts(160_001), vec![0, 80_000]);
        assert_eq!(window_starts(400_000), vec![0, 80_000, 160_000, 240_000]);
    }

    #[test]
    fn pieces_follow_voice_changes() {
        // 589 frames per window: silence, voice 1, voice 2.
        let mut window = vec![0u8; 589];
        window[100..200].fill(1);
        window[200..500].fill(2);
        let pieces = find_pieces(WINDOW, &[window]);
        assert_eq!(pieces[0], Piece { start: 100 * 270, end: 200 * 270 });
        assert_eq!(pieces.len(), 3); // the second voice speaks 5 s, that is two pieces
        assert_eq!(pieces[1].start, 200 * 270);
        assert_eq!(pieces[2].end, 500 * 270);
        assert!(find_pieces(WINDOW, &[]).is_empty());
    }

    #[test]
    fn features_match_the_reference() {
        // Reference values come from the Python version checked against sherpa-onnx.
        let samples: Vec<f32> = (0..1600)
            .map(|n| {
                let t = n as f64 / 16_000.0;
                let tau = 2.0 * std::f64::consts::PI;
                (0.3 * (tau * 440.0 * t).sin()
                    + 0.1 * (tau * 3000.0 * t).sin() * (n as f64 / 1600.0)) as f32
            })
            .collect();
        let features = Fbank::new().compute(&samples);
        assert_eq!(features.len(), 8 * MEL_BINS);
        for (frame, bin, expected) in
            [(0, 10, -0.004), (0, 60, -0.5652), (4, 18, 0.006), (7, 60, 0.941), (7, 79, 0.0)]
        {
            let value = features[frame * MEL_BINS + bin];
            assert!((value - expected).abs() < 0.02, "frame {frame} bin {bin}: {value}");
        }
        assert_eq!(Fbank::new().compute(&[0.0; 10]).len(), MEL_BINS);
    }

    /// Voice prints around one of the axes, with some noise.
    fn sample_print(voice: usize, i: usize) -> Vec<f32> {
        let mut print = vec![0.0f32; 8];
        print[voice] = 1.0;
        print[4 + i % 4] = 0.4;
        normalize(&mut print);
        print
    }

    fn meeting(voices: &[usize]) -> (Vec<Piece>, Vec<Vec<f32>>) {
        voices
            .iter()
            .enumerate()
            .map(|(i, &voice)| {
                let start = i * 40_000;
                (Piece { start, end: start + 32_000 }, sample_print(voice, i))
            })
            .unzip()
    }

    #[test]
    fn finds_voices_in_order_of_appearance() {
        let order: Vec<usize> = (0..60).map(|i| [2, 2, 0, 1][i % 4]).collect();
        let (pieces, prints) = meeting(&order);
        let turns = find_turns(&pieces, &prints, None);
        assert_eq!(turns.iter().take(3).map(|t| t.speaker).collect::<Vec<_>>(), vec![1, 2, 3]);
        assert_eq!(turns.iter().map(|t| t.speaker).max(), Some(3));
        assert_eq!(turns[0], turn(0.0, 4.5, 1)); // two pieces in a row became one turn
    }

    #[test]
    fn expected_number_wins() {
        let order: Vec<usize> = (0..60).map(|i| i % 3).collect();
        let (pieces, prints) = meeting(&order);
        let two = find_turns(&pieces, &prints, Some(2));
        assert_eq!(two.iter().map(|t| t.speaker).max(), Some(2));
        let one = find_turns(&pieces, &prints, Some(1));
        assert_eq!(one.iter().map(|t| t.speaker).max(), Some(1));
        // More people than voices: never fails, never invents too many.
        let many = find_turns(&pieces, &prints, Some(5));
        assert!(many.iter().map(|t| t.speaker).max().unwrap() <= 5);
    }

    #[test]
    fn short_and_empty_recordings_work() {
        assert!(find_turns(&[], &[], None).is_empty());
        let (pieces, prints) = meeting(&[0]);
        assert_eq!(find_turns(&pieces, &prints, None), vec![turn(0.0, 2.0, 1)]);
    }

    #[test]
    fn grouping_uses_average_distance() {
        let prints: Vec<Vec<f32>> = [0, 0, 1, 1, 0]
            .iter()
            .enumerate()
            .map(|(i, &v)| sample_print(v, i))
            .collect();
        let refs: Vec<&[f32]> = prints.iter().map(|p| &p[..]).collect();
        let mut groups = group_similar(&refs, 0.5);
        groups.iter_mut().for_each(|g| g.sort());
        groups.sort();
        assert_eq!(groups, vec![vec![0, 1, 4], vec![2, 3]]);
        assert_eq!(group_similar(&refs, 2.0).len(), 1);
    }

    #[test]
    fn phrase_is_split_between_speakers() {
        let turns = [turn(0.0, 4.0, 1), turn(5.0, 9.0, 2)];
        assert_eq!(split_phrase(1.0, 8.0, &turns), vec![turn(1.0, 4.5, 1), turn(4.5, 8.0, 2)]);
        assert_eq!(split_phrase(1.0, 3.0, &turns), vec![turn(1.0, 3.0, 1)]);
    }

    #[test]
    fn short_replies_do_not_cut_the_phrase() {
        let turns = [turn(0.0, 4.0, 1), turn(4.0, 4.5, 2), turn(4.5, 9.0, 1)];
        assert_eq!(split_phrase(0.0, 9.0, &turns), vec![turn(0.0, 9.0, 1)]);
        let replies = [turn(0.0, 0.3, 1), turn(0.4, 1.0, 2)];
        assert_eq!(split_phrase(0.0, 1.0, &replies), vec![turn(0.0, 1.0, 2)]);
    }

    #[test]
    fn unheard_phrase_goes_to_the_nearest_speaker() {
        let turns = [turn(0.0, 4.0, 1), turn(9.0, 12.0, 2)];
        assert_eq!(split_phrase(7.0, 8.0, &turns), vec![turn(7.0, 8.0, 2)]);
        assert!(split_phrase(7.0, 8.0, &[]).is_empty());
    }

    #[test]
    fn names_follow_the_voices() {
        let old = [phrase(0.0, 10.0, "system-1"), phrase(10.0, 30.0, "system-2")];
        let new = [
            phrase(0.0, 12.0, "system-2"),
            phrase(12.0, 25.0, "system-1"),
            phrase(25.0, 30.0, "system-3"),
        ];
        let matched = match_speakers(&old, &new);
        assert_eq!(matched["system-1"], "system-2");
        assert_eq!(matched["system-2"], "system-1");
    }

    #[test]
    fn separated_speakers_survive_a_new_transcription() {
        assert_eq!(speaker_id("system", 2), "system-2");
        assert_eq!(separated_track("system-2"), Some("system"));
        assert_eq!(separated_track("system"), None);
        let old = [phrase(0.0, 5.0, "system-1"), phrase(5.0, 9.0, "system-2")];
        assert_eq!(speaker_at(&old, "system", 3.0, 9.0).as_deref(), Some("system-2"));
        assert_eq!(speaker_at(&old, "mic", 3.0, 9.0), None);
        assert_eq!(speaker_at(&old, "system", 20.0, 21.0), None);
    }
}
