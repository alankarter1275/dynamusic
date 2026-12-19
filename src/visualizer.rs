use crate::config::{VisSource, VisualizerConfig};
use num_complex::Complex;
use rustfft::FftPlanner;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const FFT_SIZE: usize = 2048;
const HOP_SIZE: usize = 512;
const MONSTERCAT_FACTOR: f64 = 1.60;
const INTEGRAL_SMOOTHING: f64 = 0.77;
const GRAVITY: f64 = 0.045;
const RESTING_DOT_PX: f64 = 3.5;
const MAX_BAR_DELTA_PX: f64 = 11.5;
const IDLE_SLEEP: Duration = Duration::from_millis(100);
const SOURCE_RETRY_SLEEP: Duration = Duration::from_millis(500);

pub struct AudioSourceHandle {
    child: Option<std::process::Child>,
    reader: Box<dyn Read + Send>,
}

impl Drop for AudioSourceHandle {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Computes strictly monotonic logarithmic FFT bin cutoffs (45 Hz to min(12 kHz, Nyquist)).
pub fn compute_cutoffs(num_bars: usize, fft_size: usize, sample_rate: u32) -> Vec<usize> {
    if num_bars == 0 || fft_size < 2 || sample_rate == 0 {
        return Vec::new();
    }
    let max_bin = fft_size / 2;
    let sr = sample_rate as f64;
    let max_freq = (sr * 0.5).min(12000.0).max(45.0);
    let mut cutoffs = Vec::with_capacity(num_bars + 1);
    for i in 0..=num_bars {
        let freq = 45.0 * (max_freq / 45.0).powf(i as f64 / num_bars as f64);
        let mut bin = ((freq * fft_size as f64 / sr).floor() as usize).clamp(1, max_bin);
        if let Some(&prev) = cutoffs.last() {
            if bin <= prev {
                bin = (prev + 1).min(max_bin);
            }
        }
        cutoffs.push(bin);
    }
    cutoffs
}

/// Bilateral Monstercat smoothing filter to turn isolated peaks into a wave.
pub fn apply_monstercat(raw: &[f64], factor: f64) -> Vec<f64> {
    let mut wave = raw.to_vec();
    if wave.len() <= 1 || !factor.is_finite() || factor <= 0.0 {
        return wave;
    }
    for i in 1..wave.len() {
        wave[i] = wave[i].max(wave[i - 1] / factor);
    }
    for i in (0..wave.len() - 1).rev() {
        wave[i] = wave[i].max(wave[i + 1] / factor);
    }
    wave
}

/// Exponential moving average filter to soften rapid frame-to-frame spikes.
pub fn apply_integral(prev: &mut [f64], wave: &[f64], smoothing: f64) {
    let alpha = smoothing.clamp(0.0, 1.0);
    let inv = 1.0 - alpha;
    for (p, &w) in prev.iter_mut().zip(wave.iter()) {
        *p = *p * alpha + w * inv;
    }
}

/// Quadratic peak hang-time gravity using saturating counters to prevent overflow.
pub fn apply_quadratic_gravity(
    target: &[f64],
    bars: &mut [f64],
    fall_counters: &mut [u32],
    gravity: f64,
) {
    for ((&t, bar), counter) in target
        .iter()
        .zip(bars.iter_mut())
        .zip(fall_counters.iter_mut())
    {
        if t >= *bar {
            *bar = t.max(0.0);
            *counter = 0;
        } else if *bar <= 0.0 {
            *bar = 0.0;
        } else {
            let next = counter.saturating_add(1);
            *counter = next;
            let t_f = next as f64;
            let drop = gravity * t_f * t_f;
            *bar = (*bar - drop).max(t).max(0.0);
        }
    }
}

/// Asymmetric dual-speed automatic sensitivity control clamped to [0.2, 5.0].
pub fn update_autosens(mut sens: f64, bars: &[f64], total_rms: f64) -> f64 {
    let peak_val = bars.iter().fold(0.0f64, |a, &b| a.max(b)) * sens;
    if peak_val > 1.0 {
        let overshoot = peak_val - 1.0;
        sens *= 1.0 - (overshoot * 0.25).min(0.5);
    } else if total_rms > 0.003 {
        sens = (sens * 1.002).min(5.0);
    }
    sens.max(0.2)
}

fn open_fifo(path: &str) -> Option<(AudioSourceHandle, bool)> {
    if !std::path::Path::new(path).exists() {
        return None;
    }
    let file = std::fs::File::open(path).ok()?;
    Some((
        AudioSourceHandle {
            child: None,
            reader: Box::new(file),
        },
        true,
    ))
}

fn open_parec(bin: &str, sample_rate: u32) -> Option<(AudioSourceHandle, bool)> {
    let rate_arg = format!("--rate={sample_rate}");
    let mut child = std::process::Command::new(bin)
        .args([
            "--channels=1",
            &rate_arg,
            "--format=s16le",
            "--latency-msec=10",
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .ok()?;
    let stdout = match child.stdout.take() {
        Some(stdout) => stdout,
        None => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    Some((
        AudioSourceHandle {
            child: Some(child),
            reader: Box::new(stdout),
        },
        false,
    ))
}

pub(crate) fn open_audio_source(
    source: VisSource,
    fifo_path: &str,
    parec_bin: &str,
    sample_rate: u32,
) -> Option<(AudioSourceHandle, bool)> {
    match source {
        VisSource::Auto => open_fifo(fifo_path).or_else(|| open_parec(parec_bin, sample_rate)),
        VisSource::Fifo => open_fifo(fifo_path),
        VisSource::Parec => open_parec(parec_bin, sample_rate),
    }
}

fn sleep_until_next_tick(next_tick: &mut Instant, frame_dur: Duration) {
    *next_tick += frame_dur;
    let now = Instant::now();
    if *next_tick > now {
        std::thread::sleep(*next_tick - now);
    } else {
        *next_tick = now;
    }
}

pub fn spawn_audio_thread(
    cfg: VisualizerConfig,
    is_active: Arc<AtomicBool>,
    is_playing: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<Vec<f64>>>,
) {
    let sample_rate = cfg.sample_rate.max(1);
    let num_bars = cfg.num_bars.max(1);
    let fps = cfg.fps.max(1);
    let frame_dur = Duration::from_secs_f64(1.0 / fps as f64);
    let source = cfg.source;
    let fifo_path = cfg.fifo_path;

    let ring_buffer = Arc::new(Mutex::new(vec![0.0f32; FFT_SIZE]));

    // --- THREAD 1: Audio Reader Thread ---
    let ring_reader = ring_buffer.clone();
    let is_active_reader = is_active.clone();
    let is_playing_reader = is_playing.clone();
    if let Err(err) = std::thread::Builder::new()
        .name("audio_reader".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut hop_samples = vec![0.0f32; HOP_SIZE];
            let mut pcm_buf = Vec::new();
            let mut active_source: Option<(AudioSourceHandle, bool)> = None;

            loop {
                if !is_active_reader.load(Ordering::Relaxed)
                    || !is_playing_reader.load(Ordering::Relaxed)
                {
                    if active_source.take().is_some() {
                        ring_reader
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .fill(0.0);
                    }
                    std::thread::sleep(IDLE_SLEEP);
                    continue;
                }

                if active_source.is_none() {
                    active_source = open_audio_source(source, &fifo_path, "parec", sample_rate);
                    if active_source.is_none() {
                        std::thread::sleep(SOURCE_RETRY_SLEEP);
                        continue;
                    }
                }

                let Some((handle, reader_is_stereo)) = active_source.as_mut() else {
                    continue;
                };
                let needed = if *reader_is_stereo {
                    HOP_SIZE * 4
                } else {
                    HOP_SIZE * 2
                };
                if pcm_buf.len() != needed {
                    pcm_buf.resize(needed, 0);
                }

                if handle.reader.read_exact(&mut pcm_buf).is_err() {
                    active_source = None;
                    std::thread::sleep(IDLE_SLEEP);
                    continue;
                }

                if !is_active_reader.load(Ordering::Relaxed)
                    || !is_playing_reader.load(Ordering::Relaxed)
                {
                    active_source = None;
                    ring_reader
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .fill(0.0);
                    std::thread::sleep(IDLE_SLEEP);
                    continue;
                }

                if *reader_is_stereo {
                    for (i, chunk) in pcm_buf.chunks_exact(4).enumerate() {
                        let left = i16::from_le_bytes([chunk[0], chunk[1]]) as f32;
                        let right = i16::from_le_bytes([chunk[2], chunk[3]]) as f32;
                        hop_samples[i] = (left + right) / (2.0 * 32768.0);
                    }
                } else {
                    for (i, chunk) in pcm_buf.chunks_exact(2).enumerate() {
                        hop_samples[i] = i16::from_le_bytes([chunk[0], chunk[1]]) as f32 / 32768.0;
                    }
                }

                let mut buf = ring_reader.lock().unwrap_or_else(|e| e.into_inner());
                buf.copy_within(HOP_SIZE..FFT_SIZE, 0);
                buf[FFT_SIZE - HOP_SIZE..FFT_SIZE].copy_from_slice(&hop_samples);
            }
        })
    {
        eprintln!("dynamusic: failed to spawn audio_reader thread: {err}");
        return;
    }

    // --- THREAD 2: 4-Stage CAVA DSP Thread ---
    if let Err(err) = std::thread::Builder::new()
        .name("cava_dsp_engine".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let hann: Vec<f32> = (0..FFT_SIZE)
                .map(|n| {
                    0.5 * (1.0
                        - (2.0 * std::f32::consts::PI * n as f32 / (FFT_SIZE as f32 - 1.0)).cos())
                })
                .collect();

            let cutoffs = compute_cutoffs(num_bars, FFT_SIZE, sample_rate);
            let eq_weights: Vec<f64> = (0..num_bars).map(|i| 1.25f64.powi(i as i32)).collect();

            let mut planner = FftPlanner::<f32>::new();
            let fft = planner.plan_fft_forward(FFT_SIZE);
            let mut complex_buf = vec![Complex { re: 0.0f32, im: 0.0f32 }; FFT_SIZE];

            let mut raw_bars = vec![0.0f64; num_bars];
            let zeros = vec![0.0f64; num_bars];
            let mut integral_val = vec![0.0f64; num_bars];
            let mut cava_bars = vec![0.0f64; num_bars];
            let mut fall_counters = vec![0u32; num_bars];
            let mut sens: f64 = 1.0;
            let mut next_tick = Instant::now();

            loop {
                let active = is_active.load(Ordering::Relaxed);
                let playing = is_playing.load(Ordering::Relaxed);

                if !active || !playing {
                    if cava_bars.iter().all(|&b| b <= 0.0) {
                        std::thread::sleep(IDLE_SLEEP);
                        next_tick = Instant::now();
                        continue;
                    }

                    integral_val.fill(0.0);
                    apply_quadratic_gravity(&zeros, &mut cava_bars, &mut fall_counters, GRAVITY);
                    sens = 1.0;

                    {
                        let mut t = bar_targets.lock().unwrap_or_else(|e| e.into_inner());
                        if t.len() != num_bars {
                            t.resize(num_bars, RESTING_DOT_PX);
                        }
                        for (dst, &bar) in t.iter_mut().zip(cava_bars.iter()) {
                            *dst = bar * MAX_BAR_DELTA_PX + RESTING_DOT_PX;
                        }
                    }

                    sleep_until_next_tick(&mut next_tick, frame_dur);
                    continue;
                }

                let mut total_rms = 0.0f64;
                {
                    let buf = ring_buffer.lock().unwrap_or_else(|e| e.into_inner());
                    for (i, &sample) in buf.iter().enumerate() {
                        total_rms += (sample * sample) as f64;
                        complex_buf[i].re = sample * hann[i];
                        complex_buf[i].im = 0.0;
                    }
                }
                total_rms = (total_rms / FFT_SIZE as f64).sqrt();

                fft.process(&mut complex_buf);

                for i in 0..num_bars {
                    let start_bin = cutoffs[i];
                    let end_bin = cutoffs[i + 1].min(complex_buf.len());
                    let mut sum_sq = 0.0f64;
                    for c in &complex_buf[start_bin..end_bin] {
                        let re = c.re as f64;
                        let im = c.im as f64;
                        sum_sq += re * re + im * im;
                    }
                    let bin_count = end_bin.saturating_sub(start_bin).max(1) as f64;
                    let band_rms = (sum_sq / bin_count).sqrt() / (FFT_SIZE as f64 / 2.0);
                    raw_bars[i] = band_rms * eq_weights[i] * 12.0;
                }

                let wave_bars = apply_monstercat(&raw_bars, MONSTERCAT_FACTOR);
                apply_integral(&mut integral_val, &wave_bars, INTEGRAL_SMOOTHING);
                apply_quadratic_gravity(&integral_val, &mut cava_bars, &mut fall_counters, GRAVITY);
                sens = update_autosens(sens, &cava_bars, total_rms);

                {
                    let mut t = bar_targets.lock().unwrap_or_else(|e| e.into_inner());
                    if t.len() != num_bars {
                        t.resize(num_bars, RESTING_DOT_PX);
                    }
                    for (dst, &bar) in t.iter_mut().zip(cava_bars.iter()) {
                        let normalized = (bar * sens).clamp(0.0, 1.0);
                        *dst = normalized * MAX_BAR_DELTA_PX + RESTING_DOT_PX;
                    }
                }

                sleep_until_next_tick(&mut next_tick, frame_dur);
            }
        })
    {
        eprintln!("dynamusic: failed to spawn cava_dsp_engine thread: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cutoffs_monotonic_44100_and_48000() {
        let cutoffs_44k = compute_cutoffs(8, FFT_SIZE, 44100);
        let cutoffs_48k = compute_cutoffs(8, FFT_SIZE, 48000);

        assert_eq!(cutoffs_44k.len(), 9);
        assert_eq!(cutoffs_48k.len(), 9);
        assert!(cutoffs_44k[0] >= 1);
        assert!(cutoffs_44k[8] <= FFT_SIZE / 2);
        assert!(cutoffs_48k[0] >= 1);
        assert!(cutoffs_48k[8] <= FFT_SIZE / 2);

        for i in 1..cutoffs_44k.len() {
            assert!(
                cutoffs_44k[i] > cutoffs_44k[i - 1],
                "44.1kHz cutoffs must be strictly monotonic"
            );
            assert!(
                cutoffs_48k[i] > cutoffs_48k[i - 1],
                "48kHz cutoffs must be strictly monotonic"
            );
        }
        assert_ne!(
            cutoffs_44k, cutoffs_48k,
            "48 kHz bins must differ from 44.1 kHz bins"
        );
    }

    #[test]
    fn test_monstercat_wave_symmetry() {
        let mut raw = [0.0f64; 8];
        raw[3] = 1.0;
        let wave = apply_monstercat(&raw, 1.6);

        assert!((wave[3] - 1.0).abs() < 1e-6);
        assert!((wave[2] - 1.0 / 1.6).abs() < 1e-6);
        assert!((wave[4] - 1.0 / 1.6).abs() < 1e-6);
        assert!((wave[1] - 1.0 / 2.56).abs() < 1e-6);
        assert!((wave[5] - 1.0 / 2.56).abs() < 1e-6);
    }

    #[test]
    fn test_quadratic_gravity_hang_time_and_no_overflow() {
        let target = [0.0f64; 1];
        let mut bars = [2.0f64; 1];
        let mut fall_counters = [0u32; 1];
        let mut drops = Vec::new();

        for _ in 0..5 {
            let before = bars[0];
            apply_quadratic_gravity(&target, &mut bars, &mut fall_counters, 0.045);
            drops.push(before - bars[0]);
        }
        assert!((drops[0] - 0.045).abs() < 1e-6);
        assert!((drops[1] - 0.180).abs() < 1e-6);
        assert!((drops[2] - 0.405).abs() < 1e-6);
        assert!((drops[3] - 0.720).abs() < 1e-6);
        assert_eq!(bars[0], 0.0);

        for _ in 0..100_000 {
            apply_quadratic_gravity(&target, &mut bars, &mut fall_counters, 0.045);
        }
        assert_eq!(bars[0], 0.0);
        assert!(
            fall_counters[0] < 65_536,
            "fall_counters must stay bounded once settled at 0.0"
        );
    }

    #[test]
    fn test_autosens_clamps_bounds() {
        let high = [10.0f64; 8];
        let mut sens = 1.0;
        for _ in 0..50 {
            sens = update_autosens(sens, &high, 0.5);
        }
        assert!((sens - 0.2).abs() < 1e-6);

        let quiet = [0.01f64; 8];
        let mut sens_up = 1.0;
        for _ in 0..2_000 {
            sens_up = update_autosens(sens_up, &quiet, 0.05);
        }
        assert!((sens_up - 5.0).abs() < 1e-6);
    }

    #[test]
    fn test_missing_fifo_and_parec_command_fails_gracefully() {
        let res = open_audio_source(
            crate::config::VisSource::Auto,
            "/tmp/definitely-does-not-exist-dynamusic.fifo",
            "definitely-does-not-exist-parec-bin",
            48000,
        );
        assert!(res.is_none());
    }
}
