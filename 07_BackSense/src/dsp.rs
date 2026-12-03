//! Motor DSP server-side em Rust:
//! - Beamformer direcional Delay-and-Sum (DAS) com interpolação cúbica Catmull-Rom
//! - Filtros Biquad paramétricos (HPF, LPF, Notches 60/120 Hz) em f64 Direct Form II Transposed
//! - Dereverberação WPE (Weighted Prediction Error) online em sub-bandas STFT
//! - Noise Gate suave com histerese
//! - AGC (Controle Automático de Ganho) + Ganho Master + Soft Limiter (tanh)
//! - Analisador de espectro FFT em tempo real

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::sync::Arc;

use crate::dereverb::WpeDereverbChannel;
use crate::spectral::{NoiseProfile, SpectralDenoiserChannel};
use crate::tdoa::{arrival_times_for_angle, DoaAlgorithm};

/// Canal / modo de escuta e processamento de áudio.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ListenMode {
    Beamformer,
    M1,
    M2,
    M3,
    StereoM1M2,
}

impl Default for ListenMode {
    fn default() -> Self {
        Self::Beamformer
    }
}

/// Parâmetros configuráveis em tempo real pela interface Web.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DspConfig {
    pub doa_algorithm: DoaAlgorithm,
    pub listen_mode: ListenMode,
    pub beamformer_auto: bool,
    pub beamformer_angle_deg: f64,
    pub hpf_enabled: bool,
    pub hpf_hz: f64,
    pub lpf_enabled: bool,
    pub lpf_hz: f64,
    pub notch_hum_enabled: bool,
    pub spectral_enabled: bool,
    pub spectral_adaptive: bool,
    pub spectral_strength_pct: f64,
    pub spectral_floor_db: f64,
    pub dereverb_enabled: bool,
    pub dereverb_strength_pct: f64,
    pub noise_gate_enabled: bool,
    pub noise_gate_threshold_db: f64,
    pub agc_enabled: bool,
    pub agc_target_db: f64,
    pub agc_max_gain_db: f64,
    pub master_gain_db: f64,
    pub limiter_enabled: bool,
    pub spl_offset_db: f64,
}

impl Default for DspConfig {
    fn default() -> Self {
        Self {
            doa_algorithm: DoaAlgorithm::SrpPhat,
            listen_mode: ListenMode::Beamformer,
            beamformer_auto: true,
            beamformer_angle_deg: 0.0,
            hpf_enabled: true,
            hpf_hz: 120.0,
            lpf_enabled: true,
            lpf_hz: 12000.0,
            notch_hum_enabled: true,
            spectral_enabled: false,
            spectral_adaptive: false,
            spectral_strength_pct: 75.0,
            spectral_floor_db: -22.0,
            dereverb_enabled: false,
            dereverb_strength_pct: 100.0,
            noise_gate_enabled: false,
            noise_gate_threshold_db: -48.0,
            agc_enabled: true,
            agc_target_db: -16.0,
            agc_max_gain_db: 18.0,
            master_gain_db: 0.0,
            limiter_enabled: true,
            spl_offset_db: 88.0,
        }
    }
}

impl DspConfig {
    /// Garante que parâmetros numéricos importados/recebidos permaneçam finitos e dentro de faixas seguras.
    pub fn sanitized(mut self) -> Self {
        let def = Self::default();
        let clamp_finite = |v: f64, fallback: f64, lo: f64, hi: f64| -> f64 {
            if v.is_finite() {
                v.clamp(lo, hi)
            } else {
                fallback
            }
        };
        self.beamformer_angle_deg =
            clamp_finite(self.beamformer_angle_deg, def.beamformer_angle_deg, -180.0, 180.0);
        self.hpf_hz = clamp_finite(self.hpf_hz, def.hpf_hz, 20.0, 2000.0);
        self.lpf_hz = clamp_finite(self.lpf_hz, def.lpf_hz, 500.0, 15000.0);
        self.spectral_strength_pct =
            clamp_finite(self.spectral_strength_pct, def.spectral_strength_pct, 0.0, 100.0);
        self.spectral_floor_db =
            clamp_finite(self.spectral_floor_db, def.spectral_floor_db, -48.0, -3.0);
        self.dereverb_strength_pct =
            clamp_finite(self.dereverb_strength_pct, def.dereverb_strength_pct, 0.0, 100.0);
        self.noise_gate_threshold_db = clamp_finite(
            self.noise_gate_threshold_db,
            def.noise_gate_threshold_db,
            -80.0,
            -6.0,
        );
        self.agc_target_db = clamp_finite(self.agc_target_db, def.agc_target_db, -40.0, -3.0);
        self.agc_max_gain_db =
            clamp_finite(self.agc_max_gain_db, def.agc_max_gain_db, 0.0, 36.0);
        self.master_gain_db =
            clamp_finite(self.master_gain_db, def.master_gain_db, -24.0, 24.0);
        self.spl_offset_db =
            clamp_finite(self.spl_offset_db, def.spl_offset_db, 0.0, 130.0);
        self
    }
}

/// Métricas da saída processada enviadas na telemetria.
#[derive(Debug, Clone, Copy, Default, Serialize)]
pub struct DspMetrics {
    pub rms: f64,
    pub peak: i16,
    pub dbfs: f64,
    pub agc_gain_db: f64,
    pub gate_open: bool,
    pub active_beam_angle_deg: f64,
    pub noise_profile_ready: bool,
    pub noise_capturing: bool,
    pub noise_capture_progress: f64,
}

/// Filtro Biquad de 2ª ordem em Direct Form II Transposed (`f64`).
#[derive(Debug, Clone, Copy)]
struct Biquad {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
    z1: f64,
    z2: f64,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            z1: 0.0,
            z2: 0.0,
        }
    }

    fn set_butterworth(&mut self, highpass: bool, fc: f64, fs: f64) {
        let fc_clamped = fc.clamp(15.0, (fs * 0.45).max(20.0));
        let q = std::f64::consts::FRAC_1_SQRT_2;
        let w0 = 2.0 * PI * fc_clamped / fs;
        let cw = w0.cos();
        let sw = w0.sin();
        let alpha = sw / (2.0 * q);
        let a0 = 1.0 + alpha;
        let sign = if highpass { 1.0 } else { -1.0 };
        let b_edge = (1.0 + sign * cw) * 0.5 / a0;
        self.b0 = b_edge;
        self.b1 = -sign * (1.0 + sign * cw) / a0;
        self.b2 = b_edge;
        self.a1 = (-2.0 * cw) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    fn set_notch(&mut self, f0: f64, fs: f64, q: f64) {
        if f0 >= fs * 0.45 || f0 <= 5.0 {
            *self = Self::identity();
            return;
        }
        let w0 = 2.0 * PI * f0 / fs;
        let cw = w0.cos();
        let sw = w0.sin();
        let alpha = sw / (2.0 * q);
        let a0 = 1.0 + alpha;
        self.b0 = 1.0 / a0;
        self.b1 = (-2.0 * cw) / a0;
        self.b2 = 1.0 / a0;
        self.a1 = (-2.0 * cw) / a0;
        self.a2 = (1.0 - alpha) / a0;
    }

    #[inline]
    fn process(&mut self, x: f64) -> f64 {
        let y = self.b0 * x + self.z1;
        self.z1 = self.b1 * x - self.a1 * y + self.z2;
        self.z2 = self.b2 * x - self.a2 * y;
        y
    }

    fn reset(&mut self) {
        self.z1 = 0.0;
        self.z2 = 0.0;
    }
}

/// Beamformer Delay-and-Sum (DAS) de 3 microfones com interpolação fracionária cúbica
/// e pós-filtro espacial de coerência de Zelinski (redução extra fora do eixo sem ruído musical).
struct DelayAndSumBeamformer {
    ring: [[f64; 64]; 3],
    write_idx: usize,
    current_delays: [f64; 3],
    target_delays: [f64; 3],
    cached_sr: u32,
    zf_dc: [f64; 3],
    zf_cross_ema: f64,
    zf_auto_ema: f64,
    zf_gain: f64,
    zf_pow_alpha: f64,
    zf_att_alpha: f64,
    zf_rel_alpha: f64,
    zf_dc_alpha: f64,
}

impl DelayAndSumBeamformer {
    const RING_LEN: usize = 64;
    const BASE_LATENCY_SAMPLES: f64 = 2.0;
    /// Piso espacial de Zelinski (~ -13,15 dB adicionais além do Delay-and-Sum de 3 canais).
    const ZELINSKI_G_MIN: f64 = 0.22;

    fn new() -> Self {
        let mut bf = Self {
            ring: [[0.0; Self::RING_LEN]; 3],
            write_idx: 0,
            current_delays: [Self::BASE_LATENCY_SAMPLES; 3],
            target_delays: [Self::BASE_LATENCY_SAMPLES; 3],
            cached_sr: 0,
            zf_dc: [0.0; 3],
            zf_cross_ema: 0.0,
            zf_auto_ema: 0.0,
            zf_gain: 1.0,
            zf_pow_alpha: 0.0,
            zf_att_alpha: 0.0,
            zf_rel_alpha: 0.0,
            zf_dc_alpha: 0.0,
        };
        bf.update_time_constants(32000);
        bf
    }

    fn reset(&mut self) {
        self.ring = [[0.0; Self::RING_LEN]; 3];
        self.write_idx = 0;
        self.zf_dc = [0.0; 3];
        self.zf_cross_ema = 0.0;
        self.zf_auto_ema = 0.0;
        self.zf_gain = 1.0;
    }

    #[inline]
    fn exp_alpha(tau_s: f64, fs: f64) -> f64 {
        1.0 - (-1.0 / (tau_s * fs).max(1.0)).exp()
    }

    fn update_time_constants(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8000);
        if sr == self.cached_sr {
            return;
        }
        self.cached_sr = sr;
        let fs = sr as f64;
        self.zf_pow_alpha = Self::exp_alpha(0.008, fs);
        self.zf_att_alpha = Self::exp_alpha(0.004, fs);
        self.zf_rel_alpha = Self::exp_alpha(0.025, fs);
        self.zf_dc_alpha = 1.0 - (-2.0 * PI * 18.0 / fs).exp();
    }

    fn set_direction(&mut self, angle_deg: f64, sample_rate: u32) {
        self.update_time_constants(sample_rate);
        let times = arrival_times_for_angle(angle_deg);
        let max_t = times[0].max(times[1]).max(times[2]);
        let fs = sample_rate.max(8000) as f64;
        for c in 0..3 {
            let d = Self::BASE_LATENCY_SAMPLES + (max_t - times[c]) * fs;
            self.target_delays[c] = d.clamp(Self::BASE_LATENCY_SAMPLES, (Self::RING_LEN - 4) as f64);
        }
    }

    #[inline]
    fn read_fractional(&self, ch: usize, delay: f64) -> f64 {
        let k_int = delay.floor() as usize;
        let frac = delay - (k_int as f64);

        let idx = |lag: isize| -> usize {
            ((self.write_idx as isize - lag).rem_euclid(Self::RING_LEN as isize)) as usize
        };

        let p0 = self.ring[ch][idx((k_int as isize) - 1)];
        let p1 = self.ring[ch][idx(k_int as isize)];
        let p2 = self.ring[ch][idx((k_int as isize) + 1)];
        let p3 = self.ring[ch][idx((k_int as isize) + 2)];

        // Interpolação cúbica Catmull-Rom
        let t = frac;
        let t2 = t * t;
        let t3 = t2 * t;
        0.5 * ((2.0 * p1)
            + (-p0 + p2) * t
            + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * t2
            + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * t3)
    }

    #[inline]
    fn process_sample(&mut self, s1: f64, s2: f64, s3: f64) -> f64 {
        self.ring[0][self.write_idx] = s1;
        self.ring[1][self.write_idx] = s2;
        self.ring[2][self.write_idx] = s3;

        let mut a = [0.0_f64; 3];
        for c in 0..3 {
            // Slew suave dos atrasos evita cliques ao mover o feixe direcional
            self.current_delays[c] += 0.008 * (self.target_delays[c] - self.current_delays[c]);
            a[c] = self.read_fractional(c, self.current_delays[c]);
            self.zf_dc[c] += self.zf_dc_alpha * (a[c] - self.zf_dc[c]);
        }

        self.write_idx = (self.write_idx + 1) % Self::RING_LEN;

        let das = (a[0] + a[1] + a[2]) / 3.0;

        // Pós-filtro espacial de Zelinski sobre as amostras AC já alinhadas no tempo
        let ac0 = a[0] - self.zf_dc[0];
        let ac1 = a[1] - self.zf_dc[1];
        let ac2 = a[2] - self.zf_dc[2];
        let p_cross = (ac0 * ac1 + ac0 * ac2 + ac1 * ac2) / 3.0;
        let p_auto = (ac0 * ac0 + ac1 * ac1 + ac2 * ac2) / 3.0;

        self.zf_cross_ema += self.zf_pow_alpha * (p_cross - self.zf_cross_ema);
        self.zf_auto_ema += self.zf_pow_alpha * (p_auto - self.zf_auto_ema);

        let target_gamma = if self.zf_auto_ema > 1e-15 {
            (self.zf_cross_ema / self.zf_auto_ema).clamp(Self::ZELINSKI_G_MIN, 1.0)
        } else {
            Self::ZELINSKI_G_MIN
        };
        let g_alpha = if target_gamma >= self.zf_gain {
            self.zf_att_alpha
        } else {
            self.zf_rel_alpha
        };
        self.zf_gain += g_alpha * (target_gamma - self.zf_gain);

        das * self.zf_gain
    }
}

/// Cadeia DSP por canal (Biquads + Noise Gate + AGC).
struct DspLane {
    hpf: Biquad,
    lpf: Biquad,
    notch60: Biquad,
    notch120: Biquad,
    gate_env: f64,
    gate_gain: f64,
    gate_open: bool,
    agc_env: f64,
    agc_gain: f64,
}

impl DspLane {
    fn new() -> Self {
        Self {
            hpf: Biquad::identity(),
            lpf: Biquad::identity(),
            notch60: Biquad::identity(),
            notch120: Biquad::identity(),
            gate_env: 0.0,
            gate_gain: 1.0,
            gate_open: true,
            agc_env: 0.05,
            agc_gain: 1.0,
        }
    }

    fn reconfigure_filters(&mut self, cfg: &DspConfig, fs: f64) {
        self.hpf.set_butterworth(true, cfg.hpf_hz, fs);
        self.lpf.set_butterworth(false, cfg.lpf_hz, fs);
        self.notch60.set_notch(60.0, fs, 10.0);
        self.notch120.set_notch(120.0, fs, 10.0);
    }

    fn reset(&mut self) {
        self.hpf.reset();
        self.lpf.reset();
        self.notch60.reset();
        self.notch120.reset();
    }

    #[inline]
    fn process_eq(&mut self, mut x: f64, cfg: &DspConfig) -> f64 {
        if cfg.hpf_enabled {
            x = self.hpf.process(x);
        }
        if cfg.lpf_enabled {
            x = self.lpf.process(x);
        }
        if cfg.notch_hum_enabled {
            x = self.notch60.process(x);
            x = self.notch120.process(x);
        }
        x
    }

    #[inline]
    fn process_dynamics(&mut self, mut x: f64, cfg: &DspConfig, fs: f64) -> f64 {

        // Noise Gate suave com histerese (±3 dB) e floor de -18 dB
        if cfg.noise_gate_enabled {
            let ax = x.abs();
            let atk = 1.0 - (-1.0 / (0.005 * fs)).exp();
            let rel = 1.0 - (-1.0 / (0.120 * fs)).exp();
            let coeff = if ax > self.gate_env { atk } else { rel };
            self.gate_env += coeff * (ax - self.gate_env);

            let env_db = 20.0 * self.gate_env.max(1e-6).log10();
            if self.gate_open {
                if env_db < (cfg.noise_gate_threshold_db - 3.0) {
                    self.gate_open = false;
                }
            } else if env_db >= cfg.noise_gate_threshold_db {
                self.gate_open = true;
            }

            let target_gate_gain = if self.gate_open { 1.0 } else { 0.12589 }; // -18 dB floor
            let g_coeff = if self.gate_open { atk } else { rel * 0.6 };
            self.gate_gain += g_coeff * (target_gate_gain - self.gate_gain);
            x *= self.gate_gain;
        } else {
            self.gate_open = true;
            self.gate_gain = 1.0;
        }

        // AGC (Controle Automático de Ganho)
        if cfg.agc_enabled {
            let ax = x.abs();
            let atk = 1.0 - (-1.0 / (0.020 * fs)).exp();
            let rel = 1.0 - (-1.0 / (0.400 * fs)).exp();
            let coeff = if ax > self.agc_env { atk } else { rel };
            self.agc_env += coeff * (ax - self.agc_env);

            let desired_gain = if self.agc_env > 1e-4 {
                let target_lin = 10.0_f64.powf(cfg.agc_target_db / 20.0);
                let max_lin = 10.0_f64.powf(cfg.agc_max_gain_db.clamp(0.0, 30.0) / 20.0);
                (target_lin / self.agc_env).clamp(0.25, max_lin)
            } else {
                1.0
            };
            let g_rate = if desired_gain < self.agc_gain { atk } else { rel };
            self.agc_gain += g_rate * (desired_gain - self.agc_gain);
            x *= self.agc_gain;
        } else {
            self.agc_gain = 1.0;
        }

        // Ganho Master + Soft Limiter C1 (tanh)
        let master = 10.0_f64.powf(cfg.master_gain_db.clamp(-24.0, 30.0) / 20.0);
        x *= master;

        if cfg.limiter_enabled {
            let knee = 0.75;
            let ax = x.abs();
            if ax > knee {
                let headroom = 1.0 - knee;
                let excess = ax - knee;
                let limited = knee + headroom * (excess / headroom).tanh();
                x = if x >= 0.0 { limited } else { -limited };
            }
        }
        x.clamp(-1.0, 1.0)
    }
}

/// Analisador de espectro FFT em tempo real (`128` pontos de `0` até `Nyquist`).
pub struct SpectrumAnalyzer {
    n_fft: usize,
    ring: Vec<f64>,
    write_pos: usize,
    hann: Vec<f64>,
    fft: Arc<dyn Fft<f64>>,
    scratch: Vec<Complex<f64>>,
    bins_db: Vec<f32>,
}

impl SpectrumAnalyzer {
    pub const NUM_OUTPUT_BINS: usize = 128;

    pub fn new() -> Self {
        let n_fft = 1024;
        let fft = FftPlanner::new().plan_fft_forward(n_fft);
        let hann = (0..n_fft)
            .map(|i| 0.5 * (1.0 - (2.0 * PI * (i as f64) / ((n_fft - 1) as f64)).cos()))
            .collect();
        Self {
            n_fft,
            ring: vec![0.0; n_fft],
            write_pos: 0,
            hann,
            fft,
            scratch: vec![Complex::new(0.0, 0.0); n_fft],
            bins_db: vec![-90.0; Self::NUM_OUTPUT_BINS],
        }
    }

    pub fn push_samples(&mut self, samples: &[i16]) {
        for &s in samples {
            self.ring[self.write_pos] = (s as f64) / 32768.0;
            self.write_pos = (self.write_pos + 1) % self.n_fft;
        }
    }

    pub fn compute_bins_db(&mut self) -> &[f32] {
        let hann_sum: f64 = self.hann.iter().sum::<f64>().max(1.0);
        for i in 0..self.n_fft {
            let idx = (self.write_pos + i) % self.n_fft;
            self.scratch[i] = Complex::new(self.ring[idx] * self.hann[i], 0.0);
        }
        self.fft.process(&mut self.scratch);

        let half = self.n_fft / 2; // 512 bins
        let group = half / Self::NUM_OUTPUT_BINS; // 4 bins por ponto
        for out_i in 0..Self::NUM_OUTPUT_BINS {
            let start = out_i * group;
            let end = start + group;
            let mut max_mag = 0.0_f64;
            for k in start..end {
                let scale = if k == 0 { 1.0 } else { 2.0 } / hann_sum;
                let mag = self.scratch[k].norm() * scale;
                if mag > max_mag {
                    max_mag = mag;
                }
            }
            let db = (20.0 * max_mag.max(1e-5).log10()).clamp(-96.0, 0.0) as f32;
            // Suavização temporal para leitura visual fluida
            self.bins_db[out_i] = 0.65 * self.bins_db[out_i] + 0.35 * db;
        }
        &self.bins_db
    }
}

/// Bloco de áudio já processado pronto para reprodução, gravação e WebSocket.
pub struct ProcessedAudio {
    pub mono: Vec<i16>,
    pub stereo: Option<Vec<i16>>, // interleaved [L, R, L, R...] quando StereoM1M2
    pub metrics: DspMetrics,
}

/// Motor completo de DSP server-side.
pub struct AudioDspEngine {
    cfg: DspConfig,
    sample_rate: u32,
    beamformer: DelayAndSumBeamformer,
    lanes: [DspLane; 2],
    dereverb_lanes: [WpeDereverbChannel; 2],
    spectral_lanes: [SpectralDenoiserChannel; 2],
    noise_profile: NoiseProfile,
    last_beam_angle: f64,
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
}

impl AudioDspEngine {
    pub fn new(sample_rate: u32, cfg: DspConfig) -> Self {
        let sr = sample_rate.max(8000);
        let mut engine = Self {
            cfg: cfg.clone(),
            sample_rate: 0,
            beamformer: DelayAndSumBeamformer::new(),
            lanes: [DspLane::new(), DspLane::new()],
            dereverb_lanes: [WpeDereverbChannel::new(), WpeDereverbChannel::new()],
            spectral_lanes: [SpectralDenoiserChannel::new(), SpectralDenoiserChannel::new()],
            noise_profile: NoiseProfile::new(sr),
            last_beam_angle: cfg.beamformer_angle_deg,
            buf_l: Vec::with_capacity(1024),
            buf_r: Vec::with_capacity(1024),
        };
        engine.update_config(cfg, sr);
        engine
    }

    pub fn start_noise_capture(&mut self, duration_sec: f64) {
        self.noise_profile.start_capture(duration_sec);
    }

    pub fn clear_noise_profile(&mut self) {
        self.noise_profile.reset();
    }

    pub fn noise_spectrum_db(&self) -> Vec<f32> {
        self.noise_profile.to_display_bins_db()
    }

    pub fn normalized_noise_bins(&self) -> Option<[f64; crate::spectral::STFT_BINS]> {
        self.noise_profile.to_unit_power_bins()
    }

    pub fn update_config(&mut self, cfg: DspConfig, sample_rate: u32) {
        let sr = sample_rate.max(8000);
        let mode_changed = cfg.listen_mode != self.cfg.listen_mode;
        let sr_changed = sr != self.sample_rate;
        let dereverb_toggled = cfg.dereverb_enabled != self.cfg.dereverb_enabled;
        let filter_changed = sr_changed
            || (cfg.hpf_hz - self.cfg.hpf_hz).abs() > 0.1
            || (cfg.lpf_hz - self.cfg.lpf_hz).abs() > 0.1;

        self.cfg = cfg;
        self.sample_rate = sr;
        self.noise_profile.set_sample_rate(sr);

        if filter_changed {
            let fs = sr as f64;
            for lane in &mut self.lanes {
                lane.reconfigure_filters(&self.cfg, fs);
            }
        }
        if mode_changed || sr_changed {
            self.beamformer.reset();
            for lane in &mut self.lanes {
                lane.reset();
            }
            for sp in &mut self.spectral_lanes {
                sp.reset();
            }
        }
        if mode_changed || sr_changed || dereverb_toggled {
            for dr in &mut self.dereverb_lanes {
                dr.reset();
            }
        }
    }

    /// Processa um bloco sincronizado de 3 microfones.
    pub fn process_block(
        &mut self,
        m1: &[i16],
        m2: &[i16],
        m3: &[i16],
        sample_rate: u32,
        tdoa_angle_deg: f64,
        tdoa_confidence: f64,
    ) -> ProcessedAudio {
        if sample_rate != self.sample_rate {
            self.update_config(self.cfg.clone(), sample_rate);
        }

        let target_angle = if self.cfg.beamformer_auto {
            if tdoa_confidence > 0.15 {
                self.last_beam_angle = tdoa_angle_deg;
            }
            self.last_beam_angle
        } else {
            self.cfg.beamformer_angle_deg
        };
        self.beamformer.set_direction(target_angle, self.sample_rate);

        let n = m1.len().min(m2.len()).min(m3.len());
        let fs = self.sample_rate as f64;
        let is_stereo = self.cfg.listen_mode == ListenMode::StereoM1M2;

        // 1. Seleção espacial / Beamforming + EQ (HPF, LPF, Notches)
        self.buf_l.clear();
        self.buf_r.clear();
        for i in 0..n {
            let s1 = (m1[i] as f64) / 32768.0;
            let s2 = (m2[i] as f64) / 32768.0;
            let s3 = (m3[i] as f64) / 32768.0;

            let raw_l = match self.cfg.listen_mode {
                ListenMode::Beamformer => self.beamformer.process_sample(s1, s2, s3),
                ListenMode::M1 | ListenMode::StereoM1M2 => s1,
                ListenMode::M2 => s2,
                ListenMode::M3 => s3,
            };
            self.buf_l.push(self.lanes[0].process_eq(raw_l, &self.cfg));
            if is_stereo {
                self.buf_r.push(self.lanes[1].process_eq(s2, &self.cfg));
            }
        }

        // 1b. Dereverberação WPE online (cauda tardia > 16 ms)
        if self.cfg.dereverb_enabled {
            self.dereverb_lanes[0].process_block(&mut self.buf_l, self.cfg.dereverb_strength_pct);
            if is_stereo {
                self.dereverb_lanes[1]
                    .process_block(&mut self.buf_r, self.cfg.dereverb_strength_pct);
            }
        }

        // 2. Extração de espectro de ruído + Subtração Espectral STFT
        let apply_sub = self.cfg.spectral_enabled && !self.noise_profile.is_capturing();
        self.spectral_lanes[0].process_block(
            &mut self.buf_l,
            &mut self.noise_profile,
            true,
            self.cfg.spectral_adaptive,
            apply_sub,
            self.cfg.spectral_strength_pct,
            self.cfg.spectral_floor_db,
        );
        if is_stereo {
            self.spectral_lanes[1].process_block(
                &mut self.buf_r,
                &mut self.noise_profile,
                false,
                false,
                apply_sub,
                self.cfg.spectral_strength_pct,
                self.cfg.spectral_floor_db,
            );
        }

        // 3. Dinâmica (Noise Gate, AGC, Ganho Master, Soft Limiter) e métricas finais
        let mut mono = Vec::with_capacity(n);
        let mut stereo = if is_stereo {
            Some(Vec::with_capacity(n * 2))
        } else {
            None
        };

        let mut sum_sq = 0.0_f64;
        let mut peak: i32 = 0;

        for i in 0..n {
            let l = self.lanes[0].process_dynamics(self.buf_l[i], &self.cfg, fs);
            let out_mono_f = if is_stereo {
                let r = self.lanes[1].process_dynamics(self.buf_r[i], &self.cfg, fs);
                let l_i16 = (l * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
                let r_i16 = (r * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
                if let Some(ref mut st) = stereo {
                    st.push(l_i16);
                    st.push(r_i16);
                }
                0.5 * (l + r)
            } else {
                l
            };

            let s_i16 = (out_mono_f * 32767.0).round().clamp(-32768.0, 32767.0) as i16;
            mono.push(s_i16);
            let sf = s_i16 as f64;
            sum_sq += sf * sf;
            let ap = (s_i16 as i32).abs();
            if ap > peak {
                peak = ap;
            }
        }

        let rms = if n > 0 {
            (sum_sq / (n as f64)).sqrt()
        } else {
            0.0
        };
        let dbfs = 20.0 * (rms / 32768.0).max(1e-4).log10();

        ProcessedAudio {
            mono,
            stereo,
            metrics: DspMetrics {
                rms,
                peak: peak.min(32767) as i16,
                dbfs,
                agc_gain_db: 20.0 * self.lanes[0].agc_gain.max(1e-4).log10(),
                gate_open: self.lanes[0].gate_open,
                active_beam_angle_deg: target_angle,
                noise_profile_ready: self.noise_profile.is_ready(),
                noise_capturing: self.noise_profile.is_capturing(),
                noise_capture_progress: self.noise_profile.capture_progress(),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_beamformer_coherence_and_snr_gain() {
        let sr = 32000;
        let angle = 45.0;
        let delays = arrival_times_for_angle(angle);
        let n = 1024;
        let mut m1 = Vec::with_capacity(n);
        let mut m2 = Vec::with_capacity(n);
        let mut m3 = Vec::with_capacity(n);
        for i in 0..n {
            let t = (i as f64) / (sr as f64);
            let s = |dt: f64| -> i16 {
                let v = (2.0 * PI * 1000.0 * (t - dt)).sin();
                (v * 10000.0) as i16
            };
            m1.push(s(delays[0]));
            m2.push(s(delays[1]));
            m3.push(s(delays[2]));
        }

        let mut cfg = DspConfig::default();
        cfg.listen_mode = ListenMode::Beamformer;
        cfg.beamformer_auto = false;
        cfg.beamformer_angle_deg = angle;
        cfg.agc_enabled = false;
        cfg.hpf_enabled = false;
        cfg.lpf_enabled = false;
        cfg.notch_hum_enabled = false;

        let mut engine = AudioDspEngine::new(sr, cfg);
        // Roda 2 blocos para estabilizar slew do beamformer
        let _ = engine.process_block(&m1, &m2, &m3, sr, angle, 1.0);
        let out = engine.process_block(&m1, &m2, &m3, sr, angle, 1.0);

        // Quando alinhado perfeitamente, RMS da média dos 3 canais deve preservar ~RMS de 1 canal (~7071)
        assert!(
            out.metrics.rms > 6500.0,
            "Beamformer coerente deveria preservar amplitude (>6500), obteve {:.1}",
            out.metrics.rms
        );
        assert!(out.metrics.rms.is_finite());
    }

    #[test]
    fn test_biquad_hpf_attenuates_60hz() {
        let sr = 32000;
        let mut cfg = DspConfig::default();
        cfg.listen_mode = ListenMode::M1;
        cfg.hpf_enabled = true;
        cfg.hpf_hz = 200.0;
        cfg.lpf_enabled = false;
        cfg.notch_hum_enabled = true;
        cfg.agc_enabled = false;

        let mut engine = AudioDspEngine::new(sr, cfg);
        let n = 2048;
        let zeros = vec![0_i16; n];
        let mut sample_idx = 0usize;
        let mut last_rms = 0.0;
        // Sinal contínuo de 60 Hz por ~384 ms (6 blocos sem salto de fase entre blocos)
        for _ in 0..6 {
            let mut m1 = Vec::with_capacity(n);
            for _ in 0..n {
                let t = (sample_idx as f64) / (sr as f64);
                m1.push(((2.0 * PI * 60.0 * t).sin() * 12000.0) as i16);
                sample_idx += 1;
            }
            let out = engine.process_block(&m1, &zeros, &zeros, sr, 0.0, 0.0);
            last_rms = out.metrics.rms;
        }
        assert!(
            last_rms < 50.0,
            "HPF+Notch deveriam atenuar fortemente 60Hz contínuo, RMS={:.1}",
            last_rms
        );
    }

    fn plain_beamformer_config(listen_mode: ListenMode, angle_deg: f64) -> DspConfig {
        DspConfig {
            listen_mode,
            beamformer_auto: false,
            beamformer_angle_deg: angle_deg,
            hpf_enabled: false,
            lpf_enabled: false,
            notch_hum_enabled: false,
            spectral_enabled: false,
            noise_gate_enabled: false,
            agc_enabled: false,
            limiter_enabled: false,
            ..DspConfig::default()
        }
    }

    #[test]
    fn test_etapa2_zelinski_rejects_90deg_interferer_and_preserves_0deg_target() {
        let sr = 32000u32;
        let block_len = 1024usize;
        let synth_wave = |az: f64, dc_bias: [f64; 3]| -> (Vec<i16>, Vec<i16>, Vec<i16>) {
            let total = block_len * 4;
            let delays = arrival_times_for_angle(az);
            let mut ch = [
                Vec::with_capacity(total),
                Vec::with_capacity(total),
                Vec::with_capacity(total),
            ];
            for i in 0..total {
                let t_base = (i as f64) / (sr as f64);
                for c in 0..3 {
                    let t = t_base - delays[c];
                    let v = 0.35 * (2.0 * PI * 620.0 * t).sin()
                        + 0.30 * (2.0 * PI * 1150.0 * t + 0.4).sin()
                        + 0.25 * (2.0 * PI * 1850.0 * t + 1.0).sin()
                        + 0.20 * (2.0 * PI * 2600.0 * t + 0.2).sin();
                    ch[c].push((v * 8000.0 + dc_bias[c]).round() as i16);
                }
            }
            let [c0, c1, c2] = ch;
            (c0, c1, c2)
        };

        // Alvo na direção 0° (alinhado ao feixe)
        let (t1, t2, t3) = synth_wave(0.0, [0.0; 3]);
        let mut eng_target = AudioDspEngine::new(sr, plain_beamformer_config(ListenMode::Beamformer, 0.0));
        let mut target_rms = 0.0;
        for b in 0..4 {
            let s = b * block_len;
            let e = s + block_len;
            target_rms = eng_target
                .process_block(&t1[s..e], &t2[s..e], &t3[s..e], sr, 0.0, 1.0)
                .metrics
                .rms;
        }
        let mut eng_m1 = AudioDspEngine::new(sr, plain_beamformer_config(ListenMode::M1, 0.0));
        let ref_rms = eng_m1
            .process_block(
                &t1[3 * block_len..4 * block_len],
                &t2[3 * block_len..4 * block_len],
                &t3[3 * block_len..4 * block_len],
                sr,
                0.0,
                1.0,
            )
            .metrics
            .rms;
        let target_diff_db = 20.0 * (target_rms / ref_rms.max(1e-6)).log10();
        assert!(
            target_diff_db.abs() < 0.5,
            "Alvo em 0° deveria ser preservado em ~0 dB (diff={:.2} dB)",
            target_diff_db
        );

        // Interferente fora do eixo em +90° (com leve DC bias típico de mic MEMS)
        let (i1, i2, i3) = synth_wave(90.0, [280.0, -190.0, 140.0]);
        let mut eng_interf = AudioDspEngine::new(sr, plain_beamformer_config(ListenMode::Beamformer, 0.0));
        let mut interf_rms = 0.0;
        for b in 0..4 {
            let s = b * block_len;
            let e = s + block_len;
            interf_rms = eng_interf
                .process_block(&i1[s..e], &i2[s..e], &i3[s..e], sr, 0.0, 1.0)
                .metrics
                .rms;
        }
        let rejection_db = 20.0 * (target_rms / interf_rms.max(1e-6)).log10();
        assert!(
            rejection_db >= 14.0,
            "Zelinski + DAS deveria rejeitar interferente em 90° em >= 14 dB (obteve {:.2} dB)",
            rejection_db
        );
    }

    #[test]
    fn test_etapa2_zelinski_surpasses_das_limit_on_uncorrelated_diffuse_noise() {
        let sr = 32000u32;
        let block_len = 1024usize;
        let blocks = 5usize;
        let total = block_len * blocks;
        let dc_bias = [220.0, -160.0, 110.0];
        let mut ch = [
            Vec::with_capacity(total),
            Vec::with_capacity(total),
            Vec::with_capacity(total),
        ];
        for (c, buf) in ch.iter_mut().enumerate() {
            let mut st = 0x517C_C1B7_2722_0A95_u64
                ^ (c as u64 + 1).wrapping_mul(0x9E37_79B9_7F4A_7C15);
            for _ in 0..total {
                st = st.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let u = (((st >> 32) as u32) as f64 / (u32::MAX as f64)) * 2.0 - 1.0;
                buf.push((u * 6000.0 + dc_bias[c]).round() as i16);
            }
        }

        let mut eng_bf = AudioDspEngine::new(sr, plain_beamformer_config(ListenMode::Beamformer, 0.0));
        let mut bf_rms = 0.0;
        for b in 0..blocks {
            let s = b * block_len;
            let e = s + block_len;
            bf_rms = eng_bf
                .process_block(&ch[0][s..e], &ch[1][s..e], &ch[2][s..e], sr, 0.0, 0.0)
                .metrics
                .rms;
        }

        // Em ruído branco puro (média teórica ~3464), remove DC de M1 via HPF 30 Hz no comparador ou usa média removida
        let mean_m1 = ch[0][4 * block_len..].iter().map(|&v| v as f64).sum::<f64>() / (block_len as f64);
        let m1_ac_rms = (ch[0][4 * block_len..]
            .iter()
            .map(|&v| ((v as f64) - mean_m1).powi(2))
            .sum::<f64>()
            / (block_len as f64))
            .sqrt();

        let diffuse_att_db = 20.0 * (m1_ac_rms / bf_rms.max(1e-6)).log10();
        assert!(
            diffuse_att_db >= 15.0,
            "Zelinski deveria superar o limite de 4,77 dB do DAS alcançando >= 15 dB em ruído difuso (obteve {:.2} dB)",
            diffuse_att_db
        );
    }
}
