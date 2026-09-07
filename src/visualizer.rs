use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

pub fn spawn_audio_thread(
    is_mpd_playing_thread: Arc<AtomicBool>,
    bar_targets: Arc<Mutex<[f64; 8]>>,
) {
    let _ = std::thread::Builder::new()
        .name("audio_visualizer".into())
        .stack_size(256 * 1024)
        .spawn(move || {
            const WINDOW_SIZE: usize = 2048;
            const HOP_SIZE: usize = 512;

            // Precompute Hann window to eliminate spectral leakage & phase jitter
            let mut hann = [0.0f64; WINDOW_SIZE];
            for n in 0..WINDOW_SIZE {
                hann[n] = 0.5 * (1.0 - (2.0 * std::f64::consts::PI * n as f64 / (WINDOW_SIZE as f64 - 1.0)).cos());
            }

            // 8 Logarithmic musical center frequencies (Hz):
            // 45Hz (Sub-bass), 110Hz (Kick/Bass), 240Hz (Warmth), 550Hz (Vocals),
            // 1200Hz (Presence), 2800Hz (Snare/Clarity), 6200Hz (Brilliance), 12500Hz (Air)
            let freqs: [f64; 8] = [45.0, 110.0, 240.0, 550.0, 1200.0, 2800.0, 6200.0, 12500.0];
            let mut coeffs = [0.0f64; 8];
            for i in 0..8 {
                let omega = 2.0 * std::f64::consts::PI * freqs[i] / 44100.0;
                coeffs[i] = 2.0 * omega.cos();
            }

            // Human ear equal-loudness & pink-noise compensation curve
            // Bass has naturally massive energy, vocals and highs have lower raw amplitude
            let sensitivities: [f64; 8] = [1.00, 1.10, 1.80, 3.20, 4.80, 7.00, 10.00, 14.00];

            let mut ring_buf = vec![0.0f64; WINDOW_SIZE];
            let mut hop_samples = vec![0.0f64; HOP_SIZE];
            let mut integral_val = [0.0f64; 8];
            let mut cava_bars = [3.5f64; 8];
            let mut cava_fall = [0.0f64; 8];
            let mut rolling_peaks: [f64; 8] = [0.15; 8];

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
                            rolling_peaks[i] = 0.15;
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
                    ring_buf.copy_within(HOP_SIZE..WINDOW_SIZE, 0);
                    ring_buf[WINDOW_SIZE - HOP_SIZE..WINDOW_SIZE].copy_from_slice(&hop_samples);

                    // Windowed Goertzel Filter Bank over 2048-sample window
                    let mut q1 = [0.0f64; 8];
                    let mut q2 = [0.0f64; 8];

                    for n in 0..WINDOW_SIZE {
                        let sample_w = ring_buf[n] * hann[n];
                        for i in 0..8 {
                            let q0 = coeffs[i] * q1[i] - q2[i] + sample_w;
                            q2[i] = q1[i];
                            q1[i] = q0;
                        }
                    }

                    // Calculate raw spectral magnitudes
                    let mut magnitudes = [0.0f64; 8];
                    for i in 0..8 {
                        let mag = (q1[i] * q1[i] + q2[i] * q2[i] - q1[i] * q2[i] * coeffs[i]).max(0.0).sqrt() / (WINDOW_SIZE as f64 / 2.0);
                        magnitudes[i] = mag * sensitivities[i];
                    }

                    // 1. CAVA Leaky Integrator (temporal rise smoothing)
                    for i in 0..8 {
                        integral_val[i] = integral_val[i] * 0.65 + magnitudes[i] * 0.35;
                    }

                    // 2. Per-Band Dynamic Auto-Sensitivity (Autosens Rolling Peaks)
                    // Allows vocals, flutes, sitar, and cymbals to dance just as expressively as bass/tabla
                    let mut raw_bars = [3.5f64; 8];
                    for i in 0..8 {
                        if integral_val[i] > rolling_peaks[i] {
                            rolling_peaks[i] += (integral_val[i] - rolling_peaks[i]) * 0.14;
                        } else {
                            rolling_peaks[i] = (rolling_peaks[i] * 0.996).max(0.025);
                        }
                        let bar_scale = 11.5 / rolling_peaks[i].max(0.025);
                        raw_bars[i] = (integral_val[i] * bar_scale).clamp(0.0, 11.5) + 3.5;
                    }

                    // 3. Monstercat Liquid Wave Ripple (spatial neighbor diffusion)
                    let mut wave_bars = raw_bars;
                    for _ in 0..2 {
                        for i in 0..8 {
                            if i > 0 { wave_bars[i] = wave_bars[i].max(wave_bars[i - 1] * 0.68); }
                            if i < 7 { wave_bars[i] = wave_bars[i].max(wave_bars[i + 1] * 0.68); }
                        }
                    }

                    // 4. CAVA Progressive Gravity Falloff
                    for i in 0..8 {
                        if wave_bars[i] >= cava_bars[i] {
                            // Smooth rising curve without vibrating spikes
                            cava_bars[i] += (wave_bars[i] - cava_bars[i]) * 0.50;
                            cava_fall[i] = 0.0;
                        } else {
                            // Natural quadratic gravity acceleration downward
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
