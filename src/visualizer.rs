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
            // 8 Logarithmic musical center frequencies (Hz):
            // 45Hz (Sub-bass), 110Hz (Kick/Bass), 240Hz (Warmth), 550Hz (Vocals),
            // 1200Hz (Presence), 2800Hz (Snare/Clarity), 6200Hz (Brilliance), 12500Hz (Air)
            let freqs: [f64; 8] = [45.0, 110.0, 240.0, 550.0, 1200.0, 2800.0, 6200.0, 12500.0];
            let mut coeffs = [0.0f64; 8];
            for i in 0..8 {
                let omega = 2.0 * std::f64::consts::PI * freqs[i] / 44100.0;
                coeffs[i] = 2.0 * omega.cos();
            }

            // Frequency weighting curve
            let sensitivities: [f64; 8] = [1.25, 1.35, 1.20, 1.15, 1.25, 1.45, 1.70, 2.00];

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

                // Buffer: 512 audio samples per frame chunk (~11.6ms)
                // Stereo 16-bit: 512 * 4 = 2048 bytes; Mono 16-bit: 512 * 2 = 1024 bytes
                let mut pcm_buf = vec![0u8; if reader_is_stereo { 2048 } else { 1024 }];

                while reader.read_exact(&mut pcm_buf).is_ok() {
                    let is_playing = is_mpd_playing_thread.load(Ordering::Relaxed);
                    if !is_playing {
                        // Smoothly ease targets down to resting dots when paused
                        for i in 0..8 {
                            cava_bars[i] = 3.5;
                            cava_fall[i] = 0.0;
                            integral_val[i] = 0.0;
                        }
                        if let Ok(mut t) = bar_targets.lock() {
                            for i in 0..8 {
                                t[i] = 3.5;
                            }
                        }
                        std::thread::sleep(std::time::Duration::from_millis(30));
                        continue;
                    }

                    // Goertzel Filter Bank
                    let mut q1 = [0.0f64; 8];
                    let mut q2 = [0.0f64; 8];

                    if reader_is_stereo {
                        for chunk in pcm_buf.chunks_exact(4) {
                            let left = i16::from_le_bytes([chunk[0], chunk[1]]) as f64;
                            let right = i16::from_le_bytes([chunk[2], chunk[3]]) as f64;
                            let sample = (left + right) / (2.0 * 32768.0);
                            for i in 0..8 {
                                let q0 = coeffs[i] * q1[i] - q2[i] + sample;
                                q2[i] = q1[i];
                                q1[i] = q0;
                            }
                        }
                    } else {
                        for chunk in pcm_buf.chunks_exact(2) {
                            let sample = i16::from_le_bytes([chunk[0], chunk[1]]) as f64 / 32768.0;
                            for i in 0..8 {
                                let q0 = coeffs[i] * q1[i] - q2[i] + sample;
                                q2[i] = q1[i];
                                q1[i] = q0;
                            }
                        }
                    }

                    // Calculate raw spectral magnitudes
                    let mut magnitudes = [0.0f64; 8];
                    let mut chunk_max: f64 = 0.0;
                    for i in 0..8 {
                        let mag = (q1[i] * q1[i] + q2[i] * q2[i] - q1[i] * q2[i] * coeffs[i]).max(0.0).sqrt() / 256.0;
                        let weighted = mag * sensitivities[i];
                        magnitudes[i] = weighted;
                        if weighted > chunk_max {
                            chunk_max = weighted;
                        }
                    }

                    // 1. CAVA Leaky Integrator (temporal rise smoothing)
                    for i in 0..8 {
                        integral_val[i] = integral_val[i] * 0.55 + magnitudes[i] * 0.45;
                    }

                    // 2. Dynamic Auto-Sensitivity (Autosens Rolling Peak)
                    if chunk_max > rolling_peak {
                        rolling_peak += (chunk_max - rolling_peak) * 0.20;
                    } else {
                        rolling_peak = (rolling_peak * 0.992).max(0.045);
                    }

                    let scale = 11.5 / rolling_peak.max(0.045);
                    let mut raw_bars = [3.5f64; 8];
                    for i in 0..8 {
                        raw_bars[i] = (integral_val[i] * scale).clamp(0.0, 11.5) + 3.5;
                    }

                    // 3. Monstercat Liquid Wave Ripple (spatial neighbor influence)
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
                            // Rise smoothly to target
                            cava_bars[i] += (wave_bars[i] - cava_bars[i]) * 0.60;
                            cava_fall[i] = 0.0;
                        } else {
                            // Quadratic gravity acceleration downward
                            cava_fall[i] += 0.28;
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
