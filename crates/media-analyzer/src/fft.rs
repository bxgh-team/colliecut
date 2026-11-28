//! Pure-Rust radix-2 iterative Cooley-Tukey FFT and Hann window utilities.

use std::f64::consts::PI;

/// Generates a periodic Hann window of length `n`.
pub fn hann_window(n: usize) -> Vec<f32> {
    if n == 0 {
        return Vec::new();
    }
    if n == 1 {
        return vec![1.0];
    }
    let scale = 2.0 * PI / (n as f64);
    (0..n)
        .map(|i| (0.5 * (1.0 - (scale * (i as f64)).cos())) as f32)
        .collect()
}

/// Computes the in-place forward radix-2 Cooley-Tukey FFT of `buf`.
///
/// # Panics
/// Panics if `buf.len()` is greater than 1 and not a power of two.
pub fn fft_radix2(buf: &mut [(f32, f32)]) {
    let n = buf.len();
    if n <= 1 {
        return;
    }
    assert!(
        n.is_power_of_two(),
        "fft_radix2 length must be a power of two, got {n}"
    );

    // Bit-reversal permutation.
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            buf.swap(i, j);
        }
    }

    // Iterative butterfly stages.
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle_step = -2.0 * PI / (len as f64);
        for chunk_start in (0..n).step_by(len) {
            for k in 0..half {
                let angle = angle_step * (k as f64);
                let w_re = angle.cos() as f32;
                let w_im = angle.sin() as f32;

                let u = buf[chunk_start + k];
                let v_raw = buf[chunk_start + k + half];
                let t_re = w_re * v_raw.0 - w_im * v_raw.1;
                let t_im = w_re * v_raw.1 + w_im * v_raw.0;

                buf[chunk_start + k] = (u.0 + t_re, u.1 + t_im);
                buf[chunk_start + k + half] = (u.0 - t_re, u.1 - t_im);
            }
        }
        len <<= 1;
    }
}

/// Computes the first `N / 2` FFT magnitudes of a real-valued power-of-two slice.
///
/// Returns an empty `Vec` when `windowed.len() < 2`.
///
/// # Panics
/// Panics if `windowed.len() >= 2` and not a power of two.
pub fn real_fft_magnitudes(windowed: &[f32]) -> Vec<f32> {
    let n = windowed.len();
    if n < 2 {
        return Vec::new();
    }
    let mut scratch = Vec::with_capacity(n);
    let mut out = vec![0.0_f32; n / 2];
    real_fft_magnitudes_into(windowed, &mut scratch, &mut out);
    out
}

/// Scratch-reusing variant of [`real_fft_magnitudes`] for allocation-free frame loops.
pub(crate) fn real_fft_magnitudes_into(
    windowed: &[f32],
    scratch: &mut Vec<(f32, f32)>,
    out: &mut [f32],
) {
    let n = windowed.len();
    if n < 2 {
        return;
    }
    scratch.clear();
    scratch.extend(windowed.iter().map(|&x| (x, 0.0_f32)));
    fft_radix2(scratch);
    let half = (n / 2).min(out.len());
    for k in 0..half {
        out[k] = scratch[k].0.hypot(scratch[k].1);
    }
}
