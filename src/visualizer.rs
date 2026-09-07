use num_complex::Complex;
use rustfft::FftPlanner;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const FFT_SIZE: usize = 2048;
const HOP_SIZE: usize = 512;
const NUM_BARS: usize = 8;

pub fn spawn_audio_thread(
    is_mpd_playing_thread: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<[f64; NUM_BARS]>>,
) {
    // Shared audio ring buffer between reader and DSP thread
    let ring_buffer = Arc::new(Mutex::new(vec![0.0f32; FFT_SIZE]));

    // --- THREAD 1: Audio Reader Thread (Non-blocking I/O) ---
    let ring_reader = ring_buffer.clone();
    let is_playing_reader = is_mpd_playing_thread.clone();
    std::thread::Builder::new()
        .name("audio_reader".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            let mut hop_samples = vec![0.0f32; HOP_SIZE];
            let fifo_path = "/tmp/mpd.fifo";

            loop {
                let reader_is_stereo: bool;
                let mut reader: Box<dyn Read> = if std::path::Path::new(fifo_path).exists() {
                    match std::fs::File::open(fifo_path) {
                        Ok(file) => {
                            reader_is_stereo = true;
                            Box::new(file)
                        }
                        Err(_) => {
                            if let Ok(mut child) = std::process::Command::new("parec")
                                .args(["--channels=1", "--rate=44100", "--format=s16le", "--latency-msec=10"])
                                .stdout(std::process::Stdio::piped())
                                .spawn()
                            {
                                reader_is_stereo = false;
                                Box::new(child.stdout.take().unwrap())
                            } else {
                                std::thread::sleep(std::time::Duration::from_millis(500));
                                continue;
                            }
                        }
                    }
                } else if let Ok(mut child) = std::process::Command::new("parec")
                    .args(["--channels=1", "--rate=44100", "--format=s16le", "--latency-msec=10"])
                    .stdout(std::process::Stdio::piped())
                    .spawn()
                {
                    reader_is_stereo = false;
                    Box::new(child.stdout.take().unwrap())
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    continue;
                };

                let mut pcm_buf = vec![0u8; if reader_is_stereo { HOP_SIZE * 4 } else { HOP_SIZE * 2 }];

                while reader.read_exact(&mut pcm_buf).is_ok() {
                    if !is_playing_reader.load(Ordering::Relaxed) {
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        continue;
                    }

                    // Convert 16-bit PCM chunk into mono f32 samples (-1.0 to 1.0)
                    if reader_is_stereo {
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

                    // Slide ring buffer: shift left by HOP_SIZE and append new samples
                    if let Ok(mut buf) = ring_reader.lock() {
                        buf.copy_within(HOP_SIZE..FFT_SIZE, 0);
                        buf[FFT_SIZE - HOP_SIZE..FFT_SIZE].copy_from_slice(&hop_samples);
                    }
                }

                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        })
        .unwrap();

    // --- THREAD 2: CAVA 4-Stage DSP & Physical Simulation Thread (Steady 60 FPS) ---
    std::thread::Builder::new()
        .name("cava_dsp_engine".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            // Precompute Hann window to prevent spectral leakage
            let mut hann = [0.0f32; FFT_SIZE];
            for n in 0..FFT_SIZE {
                hann[n] = 0.5 * (1.0 - (2.0 * std::f32::consts::PI * n as f32 / (FFT_SIZE as f32 - 1.0)).cos());
            }

            // Precompute CAVA logarithmic cutoffs for 8 bars (45 Hz to 12,000 Hz)
            let mut cutoffs = [0usize; NUM_BARS + 1];
            for i in 0..=NUM_BARS {
                let freq = 45.0 * (12000.0f64 / 45.0).powf(i as f64 / NUM_BARS as f64);
                let bin = ((freq * FFT_SIZE as f64 / 44100.0).floor() as usize).max(1);
                cutoffs[i] = bin;
                if i > 0 && cutoffs[i] <= cutoffs[i - 1] {
                    cutoffs[i] = cutoffs[i - 1] + 1;
                }
            }

            // Perceptual pink noise (+3 dB/octave) compensation curve
            let mut eq_weights = [1.0f64; NUM_BARS];
            for i in 0..NUM_BARS {
                eq_weights[i] = 1.0 * 1.25f64.powi(i as i32);
            }

            // RustFFT planner
            let mut planner = FftPlanner::<f32>::new();
            let fft = planner.plan_fft_forward(FFT_SIZE);
            let mut complex_buf = vec![Complex { re: 0.0f32, im: 0.0f32 }; FFT_SIZE];

            // CAVA State variables
            let mut integral_val = [0.0f64; NUM_BARS];
            let mut cava_bars = [0.0f64; NUM_BARS];
            let mut fall_counters = [0u32; NUM_BARS];
            let mut sens: f64 = 1.0;

            loop {
                let is_playing = is_mpd_playing_thread.load(Ordering::Relaxed);

                if !is_playing {
                    // When paused, smoothly float down to resting dots (3.5px)
                    for i in 0..NUM_BARS {
                        fall_counters[i] += 1;
                        let drop = 0.045 * (fall_counters[i] * fall_counters[i]) as f64;
                        cava_bars[i] = (cava_bars[i] - drop).max(0.0);
                        integral_val[i] = 0.0;
                    }
                    if let Ok(mut t) = bar_targets.lock() {
                        for i in 0..NUM_BARS {
                            t[i] = cava_bars[i] * 11.5 + 3.5;
                        }
                    }
                    sens = 1.0;
                    std::thread::sleep(std::time::Duration::from_millis(16));
                    continue;
                }

                // Copy samples from ring buffer and apply Hann window
                let mut total_rms = 0.0f64;
                if let Ok(buf) = ring_buffer.lock() {
                    for i in 0..FFT_SIZE {
                        let sample = buf[i];
                        total_rms += (sample * sample) as f64;
                        complex_buf[i].re = sample * hann[i];
                        complex_buf[i].im = 0.0;
                    }
                }
                total_rms = (total_rms / FFT_SIZE as f64).sqrt();

                // Compute Forward FFT
                fft.process(&mut complex_buf);

                // Extract RMS magnitude for each of the 8 logarithmic frequency bands
                let mut raw_bars = [0.0f64; NUM_BARS];
                for i in 0..NUM_BARS {
                    let start_bin = cutoffs[i];
                    let end_bin = cutoffs[i + 1];
                    let mut sum_sq = 0.0f64;
                    for k in start_bin..end_bin {
                        let re = complex_buf[k].re as f64;
                        let im = complex_buf[k].im as f64;
                        sum_sq += re * re + im * im;
                    }
                    let bin_count = (end_bin - start_bin).max(1) as f64;
                    let band_rms = (sum_sq / bin_count).sqrt() / (FFT_SIZE as f64 / 2.0);
                    raw_bars[i] = band_rms * eq_weights[i] * 12.0;
                }

                // --- STAGE 1: CAVA Monstercat Bilateral Filter (Liquid Wave) ---
                const MONSTERCAT_FACTOR: f64 = 1.60;
                let mut wave_bars = raw_bars;
                // Left-to-right pass
                for i in 1..NUM_BARS {
                    wave_bars[i] = wave_bars[i].max(wave_bars[i - 1] / MONSTERCAT_FACTOR);
                }
                // Right-to-left pass
                for i in (0..NUM_BARS - 1).rev() {
                    wave_bars[i] = wave_bars[i].max(wave_bars[i + 1] / MONSTERCAT_FACTOR);
                }

                // --- STAGE 2: CAVA Integral / Temporal Rise Filter (EMA Low-Pass) ---
                // Prevents strobing and harsh spikes on transients
                for i in 0..NUM_BARS {
                    integral_val[i] = integral_val[i] * 0.77 + wave_bars[i] * 0.23;
                }

                // --- STAGE 3: CAVA Quadratic "Peak Hang-Time" Gravity Filter ---
                // delta_y = g * t^2 provides a brief hang-time at the peak before accelerating downward
                for i in 0..NUM_BARS {
                    if integral_val[i] >= cava_bars[i] {
                        cava_bars[i] = integral_val[i];
                        fall_counters[i] = 0;
                    } else {
                        fall_counters[i] += 1;
                        let drop = 0.045 * (fall_counters[i] * fall_counters[i]) as f64;
                        cava_bars[i] = (cava_bars[i] - drop).max(integral_val[i]).max(0.0);
                    }
                }

                // --- STAGE 4: CAVA Asymmetric Dual-Speed Autosens (Dynamic AGC) ---
                let peak_val = cava_bars.iter().fold(0.0f64, |a, &b| a.max(b)) * sens;
                if peak_val > 1.0 {
                    // Instant overshoot suppression (prevents bars sticking to the ceiling)
                    let overshoot = peak_val - 1.0;
                    sens *= 1.0 - (overshoot * 0.25).min(0.5);
                } else if total_rms > 0.003 {
                    // Gentle upward recovery during quiet musical passages
                    sens = (sens * 1.002).min(5.0);
                }
                sens = sens.max(0.2);

                // Output mapped heights: 3.5px resting dot to 15.0px max height
                if let Ok(mut t) = bar_targets.lock() {
                    for i in 0..NUM_BARS {
                        let normalized = (cava_bars[i] * sens).clamp(0.0, 1.0);
                        t[i] = normalized * 11.5 + 3.5;
                    }
                }

                // Solid 60 FPS update rate (16.6ms)
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
        })
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cava_logarithmic_cutoffs_monotonic() {
        let mut cutoffs = [0usize; NUM_BARS + 1];
        for i in 0..=NUM_BARS {
            let freq = 45.0 * (12000.0f64 / 45.0).powf(i as f64 / NUM_BARS as f64);
            let bin = ((freq * FFT_SIZE as f64 / 44100.0).floor() as usize).max(1);
            cutoffs[i] = bin;
            if i > 0 && cutoffs[i] <= cutoffs[i - 1] {
                cutoffs[i] = cutoffs[i - 1] + 1;
            }
        }
        for i in 1..=NUM_BARS {
            assert!(cutoffs[i] > cutoffs[i - 1], "Bar cutoffs must be strictly monotonic");
        }
        assert!(cutoffs[0] >= 1);
        assert!(cutoffs[NUM_BARS] <= FFT_SIZE / 2);
    }

    #[test]
    fn test_cava_monstercat_filter_wave() {
        let mut raw = [0.0f64; 8];
        raw[3] = 1.0; // Single isolated peak in the center
        let mut wave = raw;
        const MONSTERCAT: f64 = 1.6;
        for i in 1..8 {
            wave[i] = wave[i].max(wave[i - 1] / MONSTERCAT);
        }
        for i in (0..7).rev() {
            wave[i] = wave[i].max(wave[i + 1] / MONSTERCAT);
        }
        // Adjacent bars must be lifted into a wave
        assert!((wave[2] - 1.0 / 1.6).abs() < 1e-4);
        assert!((wave[4] - 1.0 / 1.6).abs() < 1e-4);
        assert!((wave[1] - 1.0 / (1.6 * 1.6)).abs() < 1e-4);
        assert!((wave[5] - 1.0 / (1.6 * 1.6)).abs() < 1e-4);
    }

    #[test]
    fn test_cava_quadratic_gravity_hang_time() {
        let mut bar = 1.0f64;
        let target = 0.0f64;
        let mut drops = Vec::new();
        for t in 1..=5 {
            let drop = 0.045 * (t * t) as f64;
            bar = (bar - drop).max(target);
            drops.push(drop);
        }
        // First drop should be small (apex hang-time)
        assert!((drops[0] - 0.045).abs() < 1e-4);
        // Subsequent drops accelerate quadratically
        assert!((drops[1] - 0.180).abs() < 1e-4);
        assert!((drops[2] - 0.405).abs() < 1e-4);
    }
}

