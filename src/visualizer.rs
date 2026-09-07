use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const FFT_SIZE: usize = 1024;
const HOP_SIZE: usize = 512;

// In-place Cooley-Tukey Radix-2 FFT
fn fft_radix2(re: &mut [f64], im: &mut [f64]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two());

    // 1. Bit-reversal permutation
    let mut j = 0;
    for i in 0..n {
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
    }

    // 2. Butterfly computations
    let mut len = 2;
    while len <= n {
        let half = len / 2;
        let angle = -2.0 * std::f64::consts::PI / len as f64;
        let w_step_re = angle.cos();
        let w_step_im = angle.sin();

        let mut i = 0;
        while i < n {
            let mut w_re = 1.0f64;
            let mut w_im = 0.0f64;
            for k in 0..half {
                let u_re = re[i + k];
                let u_im = im[i + k];

                let v_re = re[i + k + half] * w_re - im[i + k + half] * w_im;
                let v_im = re[i + k + half] * w_im + im[i + k + half] * w_re;

                re[i + k] = u_re + v_re;
                im[i + k] = u_im + v_im;
                re[i + k + half] = u_re - v_re;
                im[i + k + half] = u_im - v_im;

                let next_w_re = w_re * w_step_re - w_im * w_step_im;
                let next_w_im = w_re * w_step_im + w_im * w_step_re;
                w_re = next_w_re;
                w_im = next_w_im;
            }
            i += len;
        }
        len <<= 1;
    }
}

pub fn spawn_audio_thread(
    is_mpd_playing_thread: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<[f64; 8]>>,
) {
    let _ = std::thread::Builder::new()
        .name("audio_visualizer".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            // Precompute Hann window to eliminate spectral leakage
            let mut hann = [0.0f64; FFT_SIZE];
            for n in 0..FFT_SIZE {
                hann[n] = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * n as f64 / (FFT_SIZE as f64 - 1.0)).cos());
            }

            // 8 Wide Octave Band Bin Ranges (43.07 Hz per bin @ 44.1kHz):
            // B0: 43Hz - 86Hz (Sub-bass)
            // B1: 129Hz - 215Hz (Bass / Kick)
            // B2: 258Hz - 473Hz (Warmth / Lower Rhythm)
            // B3: 516Hz - 1033Hz (Male & Female Vocals / Harmonium)
            // B4: 1076Hz - 2455Hz (Lead Melody / Sitar / Flute)
            // B5: 2500Hz - 5513Hz (Vocal Presence / Acoustic Strums)
            // B6: 5550Hz - 10000Hz (Shakers / Ghungroo / Harmonics)
            // B7: 10040Hz - 16000Hz (Air / Cymbals / Sheen)
            const BAND_RANGES: [(usize, usize); 8] = [
                (1, 2),
                (3, 5),
                (6, 11),
                (12, 24),
                (25, 57),
                (58, 128),
                (129, 232),
                (233, 370),
            ];

            // Balanced perceptual equal-loudness weighting curve
            let sensitivities: [f64; 8] = [1.00, 1.10, 1.40, 2.00, 2.80, 4.00, 5.50, 7.50];

            let mut ring_buf = vec![0.0f64; FFT_SIZE];
            let mut hop_samples = vec![0.0f64; HOP_SIZE];
            let mut re_buf = [0.0f64; FFT_SIZE];
            let mut im_buf = [0.0f64; FFT_SIZE];

            let mut integral_val = [0.0f64; 8];
            let mut cava_bars = [3.5f64; 8];
            let mut cava_fall = [0.0f64; 8];
            let mut rolling_peak: f64 = 0.15;

            loop {
                // Try opening MPD FIFO first
                let fifo_path = "/tmp/mpd.fifo";
                let reader_is_stereo: bool;

                let mut reader: Box<dyn Read> = if std::path::Path::new(fifo_path).exists() {
                    match std::fs::File::open(fifo_path) {
                        Ok(file) => {
                            reader_is_stereo = true; // MPD format is 44100:16:2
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

                // Buffer: HOP_SIZE samples per step (512 samples = ~11.6ms)
                let mut pcm_buf = vec![0u8; if reader_is_stereo { HOP_SIZE * 4 } else { HOP_SIZE * 2 }];

                while reader.read_exact(&mut pcm_buf).is_ok() {
                    let is_playing = is_mpd_playing_thread.load(Ordering::Relaxed);
                    if !is_playing {
                        for i in 0..8 {
                            cava_bars[i] = 3.5;
                            cava_fall[i] = 0.0;
                            integral_val[i] = 0.0;
                        }
                        ring_buf.fill(0.0);
                        if let Ok(mut t) = bar_targets.lock() {
                            for i in 0..8 {
                                t[i] = 3.5;
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        continue;
                    }

                    // Decode PCM chunk into float samples
                    if reader_is_stereo {
                        for (i, chunk) in pcm_buf.chunks_exact(4).enumerate() {
                            let left = i16::from_le_bytes([chunk[0], chunk[1]]) as f64;
                            let right = i16::from_le_bytes([chunk[2], chunk[3]]) as f64;
                            hop_samples[i] = (left + right) / (2.0 * 32768.0);
                        }
                    } else {
                        for (i, chunk) in pcm_buf.chunks_exact(2).enumerate() {
                            hop_samples[i] = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
                        }
                    }

                    // Slide ring buffer: shift left by HOP_SIZE and copy new hop_samples to end
                    ring_buf.copy_within(HOP_SIZE..FFT_SIZE, 0);
                    ring_buf[FFT_SIZE - HOP_SIZE..FFT_SIZE].copy_from_slice(&hop_samples);

                    // Apply Hann window and prepare FFT buffers
                    for n in 0..FFT_SIZE {
                        re_buf[n] = ring_buf[n] * hann[n];
                        im_buf[n] = 0.0;
                    }

                    // Perform in-place Radix-2 FFT
                    fft_radix2(&mut re_buf, &mut im_buf);

                    // 1. Wide Octave Band Pooling (RMS energy across frequency range)
                    let mut magnitudes = [0.0f64; 8];
                    let mut chunk_max = 0.0f64;
                    for i in 0..8 {
                        let (start, end) = BAND_RANGES[i];
                        let mut sum_sq = 0.0f64;
                        for k in start..=end {
                            sum_sq += re_buf[k] * re_buf[k] + im_buf[k] * im_buf[k];
                        }
                        let count = (end - start + 1) as f64;
                        let band_rms = (sum_sq / count).sqrt() / (FFT_SIZE as f64 / 2.0);
                        let weighted = band_rms * sensitivities[i];
                        magnitudes[i] = weighted;
                        if weighted > chunk_max {
                            chunk_max = weighted;
                        }
                    }

                    // 2. CAVA Leaky Integrator (temporal rise smoothing)
                    for i in 0..8 {
                        integral_val[i] = integral_val[i] * 0.60 + magnitudes[i] * 0.40;
                    }

                    // 3. Dynamic Auto-Sensitivity (Autosens Rolling Peak)
                    if chunk_max > rolling_peak {
                        rolling_peak += (chunk_max - rolling_peak) * 0.08;
                    } else {
                        rolling_peak = (rolling_peak * 0.996).max(0.035);
                    }

                    let scale = 11.5 / rolling_peak.max(0.035);
                    let mut raw_bars = [3.5f64; 8];
                    for i in 0..8 {
                        raw_bars[i] = (integral_val[i] * scale).clamp(0.0, 11.5) + 3.5;
                    }

                    // 4. Monstercat Liquid Wave Ripple (spatial neighbor diffusion)
                    let mut wave_bars = raw_bars;
                    for _ in 0..2 {
                        for i in 0..8 {
                            if i > 0 { wave_bars[i] = wave_bars[i].max(wave_bars[i - 1] * 0.68); }
                            if i < 7 { wave_bars[i] = wave_bars[i].max(wave_bars[i + 1] * 0.68); }
                        }
                    }

                    // 5. CAVA Progressive Quadratic Gravity Falloff
                    for i in 0..8 {
                        if wave_bars[i] >= cava_bars[i] {
                            // Smooth rising curve
                            cava_bars[i] += (wave_bars[i] - cava_bars[i]) * 0.55;
                            cava_fall[i] = 0.0;
                        } else {
                            // Quadratic gravity acceleration downward
                            cava_fall[i] += 0.22;
                            cava_bars[i] = (cava_bars[i] - cava_fall[i]).max(wave_bars[i]).max(3.5);
                        }
                    }

                    // Output to GTK bar targets
                    if let Ok(mut t) = bar_targets.lock() {
                        for i in 0..8 {
                            t[i] = cava_bars[i];
                        }
                    }
                }

                // If reader closed, pause briefly before reconnecting
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        });
}
