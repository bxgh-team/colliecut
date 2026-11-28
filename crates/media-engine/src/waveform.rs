/// Computes normalized `[0.0, 1.0]` stereo peak amplitudes across `buckets` evenly spaced bins
/// from interleaved 48 kHz stereo `f32` PCM samples.
///
/// Returns an empty vector when `buckets == 0`, and `vec![0.0; buckets]` when `samples_48k_stereo`
/// contains fewer than one stereo frame.
pub fn extract_waveform_peaks(samples_48k_stereo: &[f32], buckets: usize) -> Vec<f32> {
    if buckets == 0 {
        return Vec::new();
    }
    let total_frames = samples_48k_stereo.len() / 2;
    if total_frames == 0 {
        return vec![0.0; buckets];
    }

    let mut peaks = Vec::with_capacity(buckets);
    let total_u128 = total_frames as u128;
    let buckets_u128 = buckets as u128;

    for b in 0..buckets {
        let start = ((b as u128 * total_u128) / buckets_u128) as usize;
        let end = ((((b + 1) as u128) * total_u128) / buckets_u128) as usize;
        let lo = start.min(total_frames - 1);
        let hi = end.max(lo + 1).min(total_frames);

        let mut peak = 0.0f32;
        for frame in lo..hi {
            let l = samples_48k_stereo[frame * 2];
            let r = samples_48k_stereo[frame * 2 + 1];
            if l.is_finite() {
                peak = peak.max(l.abs());
            }
            if r.is_finite() {
                peak = peak.max(r.abs());
            }
        }
        peaks.push(peak.clamp(0.0, 1.0));
    }

    peaks
}
