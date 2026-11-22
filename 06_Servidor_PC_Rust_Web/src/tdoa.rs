//! Motor de localização acústica 360° via SRP-PHAT (Steered Response Power - Phase Transform)
//! e GCC-PHAT Linear, com ponderação espectral em banda útil, interpolação 16x,
//! mapa polar de energia espacial (72 setores de 5°), refinamento sub-grau e suavização vetorial.

use crate::spectral::{STFT_BINS, STFT_N_FFT};
use rustfft::{num_complex::Complex, Fft, FftPlanner};
use serde::{Deserialize, Serialize};
use std::f64::consts::PI;
use std::sync::Arc;

/// Velocidade do som no ar (~20 °C) em m/s.
pub const SOUND_SPEED: f64 = 343.0;

/// Resolução da grade interna SRP-PHAT (1° por passo = 360 direções).
pub const SRP_GRID_SIZE: usize = 360;

/// Quantidade de setores angulares exportados para o Radar Polar Web (passo de 5°).
pub const SRP_POLAR_BINS: usize = 72;

/// Algoritmo de estimativa de Direção de Chegada (DOA).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoaAlgorithm {
    SrpPhat,
    GccPhatLinear,
}

impl Default for DoaAlgorithm {
    fn default() -> Self {
        Self::SrpPhat
    }
}

/// Coordenadas físicas dos 3 microfones INMP441 na montagem atual (em metros),
/// rotacionada em 180° no plano da PCB em relação ao topo KiCad para casar `0° = Frente real`.
/// Eixo +X = Direita (Leste), Eixo +Y = Base (Sul).
pub const MIC_POSITIONS: [[f64; 2]; 3] = [
    [0.0815, 0.1658], // M1: Base / Trás (180°)
    [0.0215, 0.0619], // M2: Topo-Esquerda (-60°)
    [0.1427, 0.0603], // M3: Topo-Direita (+60°)
];

/// Centroide geométrico do triângulo de microfones (em metros).
pub const ARRAY_CENTROID: [f64; 2] = [
    (MIC_POSITIONS[0][0] + MIC_POSITIONS[1][0] + MIC_POSITIONS[2][0]) / 3.0,
    (MIC_POSITIONS[0][1] + MIC_POSITIONS[1][1] + MIC_POSITIONS[2][1]) / 3.0,
];

/// Atraso físico máximo entre pares (~353 µs para 121 mm; margem para tolerância numérica).
const MAX_TAU_S: f64 = 0.00045;

/// Escalas radiais (`cos(elevação)`) avaliadas no SRP-PHAT para manter sensibilidade em fontes elevadas (0°, ~39°, ~56°).
const SRP_ELEV_SHELLS: [(f64, f64); 3] = [(1.0, 1.0), (0.78, 0.95), (0.56, 0.90)];

/// Calcula os atrasos teóricos de chegada `t_i` (em segundos, relativos ao centroide)
/// para uma onda plana chegando da direção `angle_deg` (0° = Frente / Topo, +90° = Direita, 180° = Trás / M1, -90° = Esquerda).
pub fn arrival_times_for_angle(angle_deg: f64) -> [f64; 3] {
    let rad = angle_deg.to_radians();
    // Vetor de propagação da onda (da fonte em direção ao arranjo) no sistema da PCB (+X Dir, +Y Sul)
    let kx = -rad.sin();
    let ky = rad.cos();
    let mut times = [0.0_f64; 3];
    for (i, pos) in MIC_POSITIONS.iter().enumerate() {
        let dx = pos[0] - ARRAY_CENTROID[0];
        let dy = pos[1] - ARRAY_CENTROID[1];
        times[i] = (dx * kx + dy * ky) / SOUND_SPEED;
    }
    times
}

fn wrap_angle_deg(mut deg: f64) -> f64 {
    while deg <= -180.0 {
        deg += 360.0;
    }
    while deg > 180.0 {
        deg -= 360.0;
    }
    deg
}

/// Índices fracionários pré-calculados nas 3 janelas GCC-PHAT (`1-2`, `1-3`, `2-3`) para um ângulo candidato.
#[derive(Debug, Clone, Copy, Default)]
struct SrpSteeringEntry {
    idx0: [usize; 3],
    frac: [f64; 3],
}

/// Resultado detalhado da estimativa direcional (SRP-PHAT / GCC-PHAT).
#[derive(Debug, Clone)]
pub struct TdoaEstimate {
    pub algorithm: DoaAlgorithm,
    pub angle_deg: f64,
    pub raw_angle_deg: f64,
    pub t12_us: f64,
    pub t13_us: f64,
    pub t23_us: f64,
    pub closure_err_us: f64,
    pub confidence: f64,
    pub srp_contrast: f64,
    pub srp_polar: Vec<f32>,
    pub srp_energy_db: Vec<f32>,
    pub adaptive_floor_rms: f64,
    pub onset_detected: bool,
    pub noise_weighted: bool,
    pub active: bool,
}

impl Default for TdoaEstimate {
    fn default() -> Self {
        Self {
            algorithm: DoaAlgorithm::SrpPhat,
            angle_deg: 0.0,
            raw_angle_deg: 0.0,
            t12_us: 0.0,
            t13_us: 0.0,
            t23_us: 0.0,
            closure_err_us: 0.0,
            confidence: 0.0,
            srp_contrast: 0.0,
            srp_polar: vec![0.0; SRP_POLAR_BINS],
            srp_energy_db: vec![-90.0; SRP_POLAR_BINS],
            adaptive_floor_rms: 0.0,
            onset_detected: false,
            noise_weighted: false,
            active: false,
        }
    }
}

/// Pré-computa a pseudoinversa `A^+ = (A^T A)^{-1} A^T` (2x3) para o sistema linear
/// `A * u = c * [t12, t13, t23]^T`.
fn build_pseudoinverse() -> [[f64; 3]; 2] {
    let a = [
        [
            MIC_POSITIONS[0][0] - MIC_POSITIONS[1][0],
            MIC_POSITIONS[0][1] - MIC_POSITIONS[1][1],
        ],
        [
            MIC_POSITIONS[0][0] - MIC_POSITIONS[2][0],
            MIC_POSITIONS[0][1] - MIC_POSITIONS[2][1],
        ],
        [
            MIC_POSITIONS[1][0] - MIC_POSITIONS[2][0],
            MIC_POSITIONS[1][1] - MIC_POSITIONS[2][1],
        ],
    ];

    let mut ata = [[0.0_f64; 2]; 2];
    for row in &a {
        ata[0][0] += row[0] * row[0];
        ata[0][1] += row[0] * row[1];
        ata[1][0] += row[1] * row[0];
        ata[1][1] += row[1] * row[1];
    }
    let det = ata[0][0] * ata[1][1] - ata[0][1] * ata[1][0];
    let inv_ata = [
        [ata[1][1] / det, -ata[0][1] / det],
        [-ata[1][0] / det, ata[0][0] / det],
    ];

    let mut pinv = [[0.0_f64; 3]; 2];
    for col in 0..3 {
        pinv[0][col] = inv_ata[0][0] * a[col][0] + inv_ata[0][1] * a[col][1];
        pinv[1][col] = inv_ata[1][0] * a[col][0] + inv_ata[1][1] * a[col][1];
    }
    pinv
}

/// Motor SRP-PHAT & GCC-PHAT reutilizável sem alocações no caminho crítico.
pub struct TdoaEngine {
    sample_rate: u32,
    window_len: usize,
    n_fft: usize,
    interp: usize,
    max_shift: usize,
    hann: Vec<f64>,
    hann_sum: f64,
    fft_fwd: Arc<dyn Fft<f64>>,
    fft_inv: Arc<dyn Fft<f64>>,
    pinv: [[f64; 3]; 2],
    spec_bufs: [Vec<Complex<f64>>; 3],
    bin_weights: Vec<f64>,
    cross_buf: Vec<Complex<f64>>,
    cc_pairs: [Vec<f64>; 3],
    srp_lut_shells: [Vec<SrpSteeringEntry>; 3],
    srp_grid: [f64; SRP_GRID_SIZE],
    srp_grid_valid: bool,
    inst_flip_streak: u8,
    last_onset: bool,
    last_reverb_tail: bool,
    last_crest_ratio: f64,
    noise_rms_floor: f64,
    floor_init: bool,
    fast_rms_env: f64,
    prev_rms: f64,
    peak_decay_env: f64,
    smooth_x: f64,
    smooth_y: f64,
    has_fix: bool,
    candidate_x: f64,
    candidate_y: f64,
    candidate_streak: u8,
    last_estimate: TdoaEstimate,
}

impl TdoaEngine {
    /// Cria um motor DOA (SRP-PHAT / GCC-PHAT) configurado para `sample_rate` Hz.
    pub fn new(sample_rate: u32) -> Self {
        let mut engine = Self {
            sample_rate: 0,
            window_len: 0,
            n_fft: 0,
            interp: 16,
            max_shift: 0,
            hann: Vec::new(),
            hann_sum: 1.0,
            fft_fwd: FftPlanner::new().plan_fft_forward(2048),
            fft_inv: FftPlanner::new().plan_fft_inverse(2048 * 16),
            pinv: build_pseudoinverse(),
            spec_bufs: [Vec::new(), Vec::new(), Vec::new()],
            bin_weights: Vec::new(),
            cross_buf: Vec::new(),
            cc_pairs: [Vec::new(), Vec::new(), Vec::new()],
            srp_lut_shells: [
                Vec::with_capacity(SRP_GRID_SIZE),
                Vec::with_capacity(SRP_GRID_SIZE),
                Vec::with_capacity(SRP_GRID_SIZE),
            ],
            srp_grid: [0.0; SRP_GRID_SIZE],
            srp_grid_valid: false,
            inst_flip_streak: 0,
            last_onset: false,
            last_reverb_tail: false,
            last_crest_ratio: 1.0,
            noise_rms_floor: 0.0,
            floor_init: false,
            fast_rms_env: 0.0,
            prev_rms: 0.0,
            peak_decay_env: 0.0,
            smooth_x: 0.0,
            smooth_y: 1.0,
            has_fix: false,
            candidate_x: 0.0,
            candidate_y: 1.0,
            candidate_streak: 0,
            last_estimate: TdoaEstimate::default(),
        };
        engine.reconfigure(sample_rate);
        engine
    }

    /// Reconfigura janelas, planos FFT e a LUT geométrica do SRP-PHAT quando a taxa de amostragem muda.
    pub fn reconfigure(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8000);
        if sr == self.sample_rate {
            return;
        }
        self.sample_rate = sr;
        self.window_len = ((sr as f64) * 0.032).round().clamp(512.0, 2048.0) as usize;
        self.n_fft = (self.window_len * 2).next_power_of_two();
        let n_ifft = self.n_fft * self.interp;

        let mut planner = FftPlanner::new();
        self.fft_fwd = planner.plan_fft_forward(self.n_fft);
        self.fft_inv = planner.plan_fft_inverse(n_ifft);

        self.hann = (0..self.window_len)
            .map(|i| {
                let denom = (self.window_len - 1).max(1) as f64;
                0.5 * (1.0 - (2.0 * PI * (i as f64) / denom).cos())
            })
            .collect();
        self.hann_sum = self.hann.iter().sum::<f64>().max(1.0);

        for b in &mut self.spec_bufs {
            b.resize(self.n_fft, Complex::new(0.0, 0.0));
        }
        self.bin_weights.resize(self.n_fft / 2, 1.0);
        self.cross_buf.resize(n_ifft, Complex::new(0.0, 0.0));

        let fs = sr as f64;
        self.max_shift = ((self.interp as f64) * fs * MAX_TAU_S)
            .round()
            .min((n_ifft / 2 - 1) as f64) as usize;
        let win_len = self.max_shift * 2 + 1;
        for cc in &mut self.cc_pairs {
            cc.resize(win_len, 0.0);
        }

        // Pré-calcula tabelas de atrasos fracionários SRP-PHAT para os 360 graus (-180° a +179°) e 3 cascas de elevação
        for lut in &mut self.srp_lut_shells {
            lut.clear();
        }
        let scale = (self.interp as f64) * fs;
        let max_idx = win_len.saturating_sub(2) as f64;
        for (s_idx, &(cos_el, _)) in SRP_ELEV_SHELLS.iter().enumerate() {
            for g in 0..SRP_GRID_SIZE {
                let deg = -180.0 + (g as f64);
                let t = arrival_times_for_angle(deg);
                let taus = [
                    (t[0] - t[1]) * cos_el,
                    (t[0] - t[2]) * cos_el,
                    (t[1] - t[2]) * cos_el,
                ];
                let mut idx0 = [0usize; 3];
                let mut frac = [0.0_f64; 3];
                for p in 0..3 {
                    let pos = ((self.max_shift as f64) + taus[p] * scale).clamp(0.0, max_idx);
                    let i0 = pos.floor() as usize;
                    idx0[p] = i0;
                    frac[p] = pos - (i0 as f64);
                }
                self.srp_lut_shells[s_idx].push(SrpSteeringEntry { idx0, frac });
            }
        }
    }

    #[allow(dead_code)]
    pub fn window_len(&self) -> usize {
        self.window_len
    }

    /// Atualiza `bin_weights` por SNR local usando o perfil de ruído normalizado (`[-1, 1]^2`),
    /// atenuando apenas bandas com ruído estacionário intenso (ex.: maquinário de galpão) sem distorcer bandas silenciosas ou filtradas por LPF.
    fn update_bin_weights(&mut self, noise_bins: Option<&[f64; STFT_BINS]>) -> (bool, usize) {
        let half_fft = self.n_fft / 2;
        self.bin_weights[..half_fft].fill(1.0);
        let Some(nb) = noise_bins else {
            return (false, 0);
        };

        let fs = self.sample_rate as f64;
        let f_min = 240.0;
        let f_max = 4800.0_f64.min(0.42 * fs);

        let mut max_noise_p = 0.0_f64;
        for &p in nb.iter() {
            if p > max_noise_p {
                max_noise_p = p;
            }
        }
        // Só aplica supressão espectral se o perfil capturado tiver energia estacionária real (> -54.6 dBFS, evita atenuar sala calma ~30 dB)
        let stationary_gate = (0.06 * max_noise_p).max(3.5e-6);
        if max_noise_p < stationary_gate {
            return (false, 0);
        }

        let norm_scale_sq = (2.0 / (32768.0 * self.hann_sum.max(1.0))).powi(2);
        let bin_ratio = (STFT_N_FFT as f64) / (self.n_fft as f64);
        let mut high_snr_bins = 0usize;

        for k in 1..half_fft {
            let freq = (k as f64) * fs / (self.n_fft as f64);
            if freq < f_min || freq > f_max {
                continue;
            }
            let b_center = ((k as f64) * bin_ratio).round() as usize;
            let b_lo = b_center.saturating_sub(1);
            let b_hi = (b_center + 1).min(STFT_BINS - 1);
            let mut noise_p = 1e-11_f64;
            for b in b_lo..=b_hi {
                if nb[b] > noise_p {
                    noise_p = nb[b];
                }
            }

            let avg_raw_pow = (self.spec_bufs[0][k].norm_sqr()
                + self.spec_bufs[1][k].norm_sqr()
                + self.spec_bufs[2][k].norm_sqr())
                / 3.0;
            let sig_pow = avg_raw_pow * norm_scale_sq;

            // Apenas atenua bins onde existe ruído estacionário forte (evita que LPF em DspEngine engane o TDOA)
            if noise_p > stationary_gate {
                let snr = (sig_pow / noise_p).max(0.0);
                self.bin_weights[k] = ((snr - 1.5) / (snr + 1.0)).clamp(0.08, 1.0);
            } else if sig_pow > 3.5 * stationary_gate {
                high_snr_bins += 1;
            }
        }

        (true, high_snr_bins)
    }

    /// Calcula a curva GCC-PHAT normalizada `[-1..1]` em `cc_pairs[pair_idx]` e retorna `(tau_segundos, coerência_pico)`.
    fn gcc_phat_pair(&mut self, pair_idx: usize, idx_sig: usize, idx_ref: usize) -> (f64, f64) {
        let n_fft = self.n_fft;
        let n_ifft = n_fft * self.interp;
        let half_fft = n_fft / 2;
        let fs = self.sample_rate as f64;
        let f_min = 240.0;
        let f_max = 4800.0_f64.min(0.42 * fs);

        self.cross_buf.fill(Complex::new(0.0, 0.0));

        // 1ª passagem: mede energia máxima na banda sem aliasing espacial (240..1550 Hz, onde d=12cm < lambda/2)
        // e na banda total para ancorar sons complexos na região livre de lóbulos secundários.
        let mut max_unaliased_eff = 0.0_f64;
        let mut max_eff_mag = 0.0_f64;
        let mut max_raw_mag = 0.0_f64;
        for k in 1..half_fft {
            let freq = (k as f64) * fs / (n_fft as f64);
            if freq < f_min || freq > f_max {
                continue;
            }
            let prod = self.spec_bufs[idx_sig][k] * self.spec_bufs[idx_ref][k].conj();
            let mag = prod.norm();
            if mag > max_raw_mag {
                max_raw_mag = mag;
            }
            let eff = mag * self.bin_weights[k];
            if eff > max_eff_mag {
                max_eff_mag = eff;
            }
            if freq <= 1550.0 && eff > max_unaliased_eff {
                max_unaliased_eff = eff;
            }
        }
        let reg = (0.015 * max_raw_mag).max(1e-12);
        let inv_max_eff = 1.0 / max_eff_mag.max(1e-12);
        // Se o som possui fundamentais/formantes na faixa sem aliasing (240..1550 Hz),
        // prioriza fortemente essa faixa para eliminar saltos por grating lobes em sons complexos.
        let has_unaliased_core = max_unaliased_eff >= 0.12 * max_eff_mag;

        let mut sum_weights = 0.0_f64;
        for k in 1..half_fft {
            let freq = (k as f64) * fs / (n_fft as f64);
            if freq < f_min || freq > f_max {
                continue;
            }
            let prod = self.spec_bufs[idx_sig][k] * self.spec_bufs[idx_ref][k].conj();
            let mag = prod.norm();
            if mag <= 1e-12 {
                continue;
            }
            let rel_eff = (mag * self.bin_weights[k] * inv_max_eff).clamp(0.0, 1.0);
            // Mantém formantes secundárias (rel_eff >= 0.015 em potência) para quebrar o aliasing frente/trás de 1638 Hz
            if rel_eff < 0.015 {
                continue;
            }
            // Preserva peso pleno em 240..2400 Hz (ambos os lados do ciclo de 1638 Hz) e atenua apenas > 2400 Hz
            let w_band = if has_unaliased_core && freq > 2400.0 {
                (2400.0 / freq).powf(1.6).clamp(0.18, 1.0)
            } else if freq > 2800.0 {
                (2800.0 / freq).powf(1.6).clamp(0.20, 1.0)
            } else {
                1.0
            };
            let w_prominence = rel_eff.powf(0.28);
            let w_total = self.bin_weights[k] * w_band * w_prominence;

            let weighted = (prod / (mag + reg)) * w_total;
            sum_weights += weighted.norm();
            self.cross_buf[k] = weighted;
            self.cross_buf[n_ifft - k] = weighted.conj();
        }

        self.fft_inv.process(&mut self.cross_buf);

        let max_shift = self.max_shift;
        let win_len = max_shift * 2 + 1;
        let inv_max_possible = 1.0 / (2.0 * sum_weights).max(1e-9);

        let cc = &mut self.cc_pairs[pair_idx];
        for i in 0..max_shift {
            cc[i] = self.cross_buf[n_ifft - max_shift + i].re * inv_max_possible;
        }
        for i in 0..=max_shift {
            cc[max_shift + i] = self.cross_buf[i].re * inv_max_possible;
        }

        // Busca pico de correlação positiva (microfones têm mesma polaridade)
        let mut peak_idx = 0usize;
        let mut peak_val = f64::NEG_INFINITY;
        for (i, &val) in cc[..win_len].iter().enumerate() {
            if val > peak_val {
                peak_val = val;
                peak_idx = i;
            }
        }

        // Refinamento parabólico sub-amostra nos 3 pontos ao redor do pico
        let delta = if peak_idx > 0 && peak_idx + 1 < win_len {
            let y0 = cc[peak_idx - 1];
            let y1 = cc[peak_idx];
            let y2 = cc[peak_idx + 1];
            let denom = y0 - 2.0 * y1 + y2;
            if denom.abs() > 1e-12 {
                (0.5 * (y0 - y2) / denom).clamp(-0.5, 0.5)
            } else {
                0.0
            }
        } else {
            0.0
        };

        let coherence = peak_val.clamp(0.0, 1.0);
        let shift = (peak_idx as f64 + delta) - (max_shift as f64);
        let tau = shift / ((self.interp as f64) * fs);
        (tau, coherence)
    }

    /// Avalia a potência SRP-PHAT exata para um ângulo arbitrário `angle_deg` nas 3 cascas de elevação.
    fn eval_srp_at_angle(&self, angle_deg: f64) -> f64 {
        let t = arrival_times_for_angle(angle_deg);
        let base_taus = [t[0] - t[1], t[0] - t[2], t[1] - t[2]];
        let scale = (self.interp as f64) * (self.sample_rate as f64);
        let max_idx = (self.max_shift * 2).saturating_sub(1) as f64;
        let mut best_shell = f64::NEG_INFINITY;
        for &(cos_el, shell_w) in &SRP_ELEV_SHELLS {
            let mut sum = 0.0_f64;
            for p in 0..3 {
                let pos = ((self.max_shift as f64) + base_taus[p] * cos_el * scale).clamp(0.0, max_idx);
                let i0 = pos.floor() as usize;
                let frac = pos - (i0 as f64);
                let cc = &self.cc_pairs[p];
                sum += cc[i0] * (1.0 - frac) + cc[i0 + 1] * frac;
            }
            let val = (sum / 3.0) * shell_w;
            if val > best_shell {
                best_shell = val;
            }
        }
        best_shell
    }

    /// Interpola linearmente o mapa `srp_grid` (360°) em um ângulo arbitrário.
    fn interp_srp_grid(&self, angle_deg: f64) -> f64 {
        let wrapped = wrap_angle_deg(angle_deg);
        let pos = (wrapped + 180.0).rem_euclid(360.0);
        let g0 = (pos.floor() as usize) % SRP_GRID_SIZE;
        let g1 = (g0 + 1) % SRP_GRID_SIZE;
        let frac = pos - pos.floor();
        self.srp_grid[g0] * (1.0 - frac) + self.srp_grid[g1] * frac
    }

    /// Varre os 360 graus via LUT SRP-PHAT, acumula temporalmente em sons contínuos para suprimir lóbulos espúrios
    /// e refina o pico global em sub-grau.
    fn compute_srp_phat(&mut self, array_dbfs: f64) -> (f64, f64, f64, Vec<f32>, Vec<f32>) {
        let mut inst_vals = [0.0_f64; SRP_GRID_SIZE];
        let mut inst_best_g = 0usize;
        let mut inst_best_val = f64::NEG_INFINITY;

        for g in 0..SRP_GRID_SIZE {
            let mut max_shell = f64::NEG_INFINITY;
            for (s_idx, &(_, shell_w)) in SRP_ELEV_SHELLS.iter().enumerate() {
                let entry = self.srp_lut_shells[s_idx][g];
                let mut sum = 0.0_f64;
                for p in 0..3 {
                    let i0 = entry.idx0[p];
                    let f = entry.frac[p];
                    let cc = &self.cc_pairs[p];
                    sum += cc[i0] * (1.0 - f) + cc[i0 + 1] * f;
                }
                let sv = (sum / 3.0) * shell_w;
                if sv > max_shell {
                    max_shell = sv;
                }
            }
            inst_vals[g] = max_shell;
            if max_shell > inst_best_val {
                inst_best_val = max_shell;
                inst_best_g = g;
            }
        }

        let mut prev_best_g = inst_best_g;
        if self.srp_grid_valid {
            let mut prev_best_val = f64::NEG_INFINITY;
            for g in 0..SRP_GRID_SIZE {
                if self.srp_grid[g] > prev_best_val {
                    prev_best_val = self.srp_grid[g];
                    prev_best_g = g;
                }
            }
            let diff = inst_best_g.abs_diff(prev_best_g);
            let flip_deg = diff.min(SRP_GRID_SIZE - diff) as f64;
            let opp_g = (inst_best_g + SRP_GRID_SIZE / 2) % SRP_GRID_SIZE;
            let inst_margin = inst_best_val - inst_vals[opp_g].max(inst_vals[prev_best_g]);
            if flip_deg >= 50.0
                && !self.last_reverb_tail
                && inst_best_val >= 0.36
                && inst_margin >= 0.12
            {
                self.inst_flip_streak = self.inst_flip_streak.saturating_add(1);
            } else {
                self.inst_flip_streak = 0;
            }
        } else {
            self.inst_flip_streak = 0;
        }

        let alpha_grid = if !self.srp_grid_valid || self.last_onset || !self.last_estimate.active {
            self.inst_flip_streak = 0;
            1.0
        } else if self.inst_flip_streak >= 2 {
            0.78
        } else if self.last_reverb_tail {
            0.10
        } else if self.last_crest_ratio < 0.65 {
            0.18
        } else {
            0.32
        };

        let mut best_g = 0usize;
        let mut best_val = f64::NEG_INFINITY;

        for g in 0..SRP_GRID_SIZE {
            let inst_val = inst_vals[g];
            let val = if alpha_grid >= 0.999 {
                inst_val
            } else {
                (1.0 - alpha_grid) * self.srp_grid[g] + alpha_grid * inst_val
            };
            self.srp_grid[g] = val;
            if val > best_val {
                best_val = val;
                best_g = g;
            }
        }
        self.srp_grid_valid = true;

        let eval_combined = |s: &Self, ang: f64| -> f64 {
            if alpha_grid >= 0.999 {
                s.eval_srp_at_angle(ang)
            } else {
                alpha_grid * s.eval_srp_at_angle(ang) + (1.0 - alpha_grid) * s.interp_srp_grid(ang)
            }
        };

        // Busca fina em passos de 0.20° ao redor de best_g + ajuste parabólico para precisão < 0.1°
        let base_deg = -180.0 + (best_g as f64);
        let step_fine = 0.20_f64;
        let mut fine_best_deg = base_deg;
        let mut fine_best_val = best_val;
        for k in -6..=6 {
            let cand = base_deg + (k as f64) * step_fine;
            let v = eval_combined(self, cand);
            if v > fine_best_val {
                fine_best_val = v;
                fine_best_deg = cand;
            }
        }
        let ym = eval_combined(self, fine_best_deg - step_fine);
        let y0 = fine_best_val;
        let yp = eval_combined(self, fine_best_deg + step_fine);
        let denom = ym - 2.0 * y0 + yp;
        let delta_fine = if denom.abs() > 1e-12 {
            (0.5 * (ym - yp) / denom).clamp(-0.5, 0.5) * step_fine
        } else {
            0.0
        };
        let srp_angle_deg = wrap_angle_deg(fine_best_deg + delta_fine);

        // Calcula nível médio fora do lóbulo principal (> 25° do pico) para medir o contraste espacial
        let mut sidelobe_sum = 0.0_f64;
        let mut sidelobe_cnt = 0usize;
        for g in 0..SRP_GRID_SIZE {
            let diff = g.abs_diff(best_g);
            let circ_dist = diff.min(SRP_GRID_SIZE - diff);
            if circ_dist > 25 {
                sidelobe_sum += self.srp_grid[g].max(0.0);
                sidelobe_cnt += 1;
            }
        }
        let sidelobe_mean = if sidelobe_cnt > 0 {
            sidelobe_sum / (sidelobe_cnt as f64)
        } else {
            0.0
        };

        let peak_pos = fine_best_val.max(0.0);
        let srp_contrast = if peak_pos > 1e-6 {
            ((peak_pos - sidelobe_mean) / peak_pos).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let peak_score = ((peak_pos - 0.16) / 0.42).clamp(0.0, 1.0);
        let contrast_score = ((srp_contrast - 0.14) / 0.42).clamp(0.0, 1.0);
        let srp_confidence = (peak_score * (0.40 + 0.60 * contrast_score)).clamp(0.0, 1.0);

        // Exporta 72 setores polares (5° por setor, de -180° a +175°): contorno normalizado + energia direcional em dBFS
        let mut polar = Vec::with_capacity(SRP_POLAR_BINS);
        let mut energy_db = Vec::with_capacity(SRP_POLAR_BINS);
        let floor = sidelobe_mean * 0.75;
        let span = (peak_pos - floor).max(1e-6);
        let env_scale = peak_pos.clamp(0.25, 1.0);
        for b in 0..SRP_POLAR_BINS {
            let g0 = b * 5;
            let mut max_sec = 0.0_f64;
            for offset in 0..5 {
                let v = self.srp_grid[(g0 + offset) % SRP_GRID_SIZE];
                if v > max_sec {
                    max_sec = v;
                }
            }
            let raw_norm = ((max_sec - floor) / span).clamp(0.0, 1.0);
            let norm = raw_norm.powf(1.35) * env_scale;
            polar.push(norm as f32);

            // Modula o nível físico medido (dBFS) pelo contraste direcional SRP para representar
            // concentração espacial da energia acústica (campo difuso = mapa uniforme no nível do array)
            let drop_db = 18.0 * srp_contrast * (1.0 - raw_norm.powf(1.2));
            energy_db.push((array_dbfs - drop_db).clamp(-90.0, 0.0) as f32);
        }

        (srp_angle_deg, srp_confidence, srp_contrast, polar, energy_db)
    }

    /// Atualiza o piso adaptativo de ruído RMS e retorna `(adaptive_thresh, onset_detected, is_reverb_tail)`.
    fn update_adaptive_vad(&mut self, max_rms: f64, min_rms_floor: f64) -> (f64, bool, bool) {
        let floor_min = min_rms_floor.max(15.0);
        if !self.floor_init {
            self.noise_rms_floor = floor_min.min(max_rms.max(floor_min));
            self.fast_rms_env = self.noise_rms_floor;
            self.prev_rms = max_rms;
            self.peak_decay_env = max_rms;
            self.floor_init = true;
        } else {
            let is_steady = (max_rms - self.prev_rms).abs() < 0.12 * self.prev_rms.max(1.0);
            let rate = if max_rms < self.noise_rms_floor {
                0.20 // Queda rápida para acompanhar pausas silenciosas
            } else if is_steady {
                0.045 // Ruído verdadeiramente estacionário adapta em ~30 janelas sem engolir fala ou testes direcionais curtos
            } else {
                0.002 // Transiente / fala: preserva o piso sem contaminá-lo
            };
            self.noise_rms_floor = (1.0 - rate) * self.noise_rms_floor + rate * max_rms;
        }

        let adaptive_thresh = (self.noise_rms_floor * 1.35).max(min_rms_floor);
        let onset_detected =
            max_rms > self.fast_rms_env.max(self.noise_rms_floor).max(1.0) * 1.55;
        let is_reverb_tail =
            !onset_detected && max_rms < self.peak_decay_env * 0.80 && max_rms < self.prev_rms * 0.92;

        self.fast_rms_env = if max_rms > self.fast_rms_env {
            0.45 * self.fast_rms_env + 0.55 * max_rms
        } else {
            0.78 * self.fast_rms_env + 0.22 * max_rms
        };
        self.peak_decay_env = if onset_detected || max_rms > self.peak_decay_env {
            max_rms
        } else {
            (self.peak_decay_env * 0.90).max(max_rms * 0.50)
        };
        self.last_crest_ratio = (max_rms / self.peak_decay_env.max(1.0)).clamp(0.0, 1.0);
        self.prev_rms = max_rms;

        (adaptive_thresh, onset_detected, is_reverb_tail)
    }

    /// Processa janelas sincronizadas com VAD adaptativo, precedência de *onset* e ponderação espectral opcional por perfil de ruído.
    pub fn process_with_options(
        &mut self,
        m1: &[f32],
        m2: &[f32],
        m3: &[f32],
        sample_rate: u32,
        vad_rms_thresh: f64,
        algorithm: DoaAlgorithm,
        noise_bins: Option<&[f64; STFT_BINS]>,
    ) -> TdoaEstimate {
        self.reconfigure(sample_rate);
        let avail = m1.len().min(m2.len()).min(m3.len());
        let len = avail.min(self.window_len);
        if len < 128 {
            return self.last_estimate.clone();
        }
        // Usa sempre as `len` amostras mais recentes do buffer circular
        let start = avail.saturating_sub(len);
        let s1 = &m1[start..start + len];
        let s2 = &m2[start..start + len];
        let s3 = &m3[start..start + len];

        // Filtro passa-altas de 1ª ordem em 240 Hz para o cálculo de RMS acústico (rejeita zumbido 60..180 Hz da fonte I2S)
        let hpf_alpha = 1.0 / (1.0 + (2.0 * PI * 240.0) / (self.sample_rate as f64));
        let mut max_rms = 0.0_f64;
        let mut rms_sq_sum = 0.0_f64;
        let mut means = [0.0_f64; 3];
        for (c, ch) in [s1, s2, s3].iter().enumerate() {
            let mean: f64 = ch.iter().map(|&v| v as f64).sum::<f64>() / (len as f64);
            means[c] = mean;
            let mut prev_x = (ch[0] as f64) - mean;
            let mut prev_y = 0.0_f64;
            let mut sq = 0.0_f64;
            for &v in ch.iter() {
                let x = (v as f64) - mean;
                let y = hpf_alpha * (prev_y + x - prev_x);
                prev_x = x;
                prev_y = y;
                sq += y * y;
            }
            let mean_sq = sq / (len as f64);
            rms_sq_sum += mean_sq;
            let rms = mean_sq.sqrt();
            if rms > max_rms {
                max_rms = rms;
            }
        }
        let array_rms = (rms_sq_sum / 3.0).sqrt();
        let array_dbfs =
            (20.0 * ((array_rms / 32768.0).max(3.16227766e-5)).log10()).clamp(-90.0, 0.0);

        let (adaptive_thresh, onset_detected, is_reverb_tail) =
            self.update_adaptive_vad(max_rms, vad_rms_thresh);
        self.last_onset = onset_detected;
        self.last_reverb_tail = is_reverb_tail;

        if max_rms < vad_rms_thresh {
            let mut est = self.last_estimate.clone();
            est.algorithm = algorithm;
            est.adaptive_floor_rms = self.noise_rms_floor;
            est.onset_detected = false;
            est.noise_weighted = noise_bins.is_some();
            est.active = false;
            est.confidence *= 0.9;
            for v in &mut est.srp_polar {
                *v *= 0.85;
            }
            est.srp_energy_db = vec![array_dbfs as f32; SRP_POLAR_BINS];
            self.last_estimate = est.clone();
            return est;
        }

        let offset = self.window_len.saturating_sub(len);
        let inputs = [s1, s2, s3];
        for (c, ch) in inputs.iter().enumerate() {
            self.spec_bufs[c].fill(Complex::new(0.0, 0.0));
            let mean = means[c];
            for i in 0..len {
                let w = self.hann[offset + i];
                self.spec_bufs[c][i] = Complex::new(((ch[i] as f64) - mean) * w, 0.0);
            }
            self.fft_fwd.process(&mut self.spec_bufs[c]);
        }

        let (noise_weighted, high_snr_bins) = self.update_bin_weights(noise_bins);
        let vad_triggered =
            (max_rms >= adaptive_thresh) || (noise_weighted && high_snr_bins >= 4);

        let (t12, coh12) = self.gcc_phat_pair(0, 0, 1);
        let (t13, coh13) = self.gcc_phat_pair(1, 0, 2);
        let (t23, coh23) = self.gcc_phat_pair(2, 1, 2);

        let closure_err_us = (t12 + t23 - t13).abs() * 1e6;
        let min_coh = coh12.min(coh13).min(coh23);
        let coh_score = ((min_coh - 0.22) / 0.55).clamp(0.0, 1.0);
        let closure_score = (1.0 - (closure_err_us / 95.0)).clamp(0.0, 1.0);
        let linear_confidence = (coh_score * closure_score).clamp(0.0, 1.0);

        let b = [SOUND_SPEED * t12, SOUND_SPEED * t13, SOUND_SPEED * t23];
        let ux = self.pinv[0][0] * b[0] + self.pinv[0][1] * b[1] + self.pinv[0][2] * b[2];
        let uy = self.pinv[1][0] * b[0] + self.pinv[1][1] * b[1] + self.pinv[1][2] * b[2];
        let dx = -ux;
        let dy = uy;
        let linear_angle_deg =
            if dx.is_finite() && dy.is_finite() && (dx.abs() > 1e-9 || dy.abs() > 1e-9) {
                dx.atan2(dy).to_degrees()
            } else {
                self.last_estimate.raw_angle_deg
            };

        let (srp_angle_deg, srp_confidence, srp_contrast, srp_polar, srp_energy_db) =
            self.compute_srp_phat(array_dbfs);

        // Mesmo quando o ruído estacionário não dispara o gatilho de detecção de evento,
        // mantém o mapa de calor acústico (dBFS) atualizado para visualização do ruído contínuo.
        if !vad_triggered {
            let mut est = self.last_estimate.clone();
            est.algorithm = algorithm;
            est.adaptive_floor_rms = self.noise_rms_floor;
            est.onset_detected = false;
            est.noise_weighted = noise_weighted;
            est.active = false;
            est.confidence *= 0.9;
            est.srp_contrast = srp_contrast;
            for v in &mut est.srp_polar {
                *v *= 0.85;
            }
            est.srp_energy_db = srp_energy_db;
            self.last_estimate = est.clone();
            return est;
        }

        let (raw_angle_deg, base_confidence) = match algorithm {
            DoaAlgorithm::SrpPhat => (srp_angle_deg, srp_confidence),
            DoaAlgorithm::GccPhatLinear => (linear_angle_deg, linear_confidence),
        };
        // Penaliza frames onde os 3 pares apresentam forte inconsistência de fechamento (multi-caminho severo)
        let closure_penalty = if closure_err_us > 110.0 {
            (1.0 - ((closure_err_us - 110.0) / 180.0)).clamp(0.35, 1.0)
        } else {
            1.0
        };
        let confidence = (base_confidence * closure_penalty).clamp(0.0, 1.0);

        // Ignora frames incoerentes (ruído difuso / zumbido 60 Hz fora de banda) para não arrastar o ponteiro
        if confidence < 0.25 {
            let mut est = self.last_estimate.clone();
            est.algorithm = algorithm;
            est.raw_angle_deg = raw_angle_deg;
            est.t12_us = t12 * 1e6;
            est.t13_us = t13 * 1e6;
            est.t23_us = t23 * 1e6;
            est.closure_err_us = closure_err_us;
            est.confidence = confidence;
            est.srp_contrast = srp_contrast;
            est.srp_polar = srp_polar;
            est.srp_energy_db = srp_energy_db;
            est.adaptive_floor_rms = self.noise_rms_floor;
            est.onset_detected = false;
            est.noise_weighted = noise_weighted;
            est.active = false;
            self.last_estimate = est.clone();
            return est;
        }

        // Suavização vetorial circular com Precedência (Haas) e Filtro Anti-Salto para sons complexos
        let rad = raw_angle_deg.to_radians();
        let nx = rad.sin();
        let ny = rad.cos();

        if !self.has_fix {
            self.smooth_x = nx;
            self.smooth_y = ny;
            self.candidate_x = nx;
            self.candidate_y = ny;
            self.candidate_streak = 0;
            self.has_fix = true;
        } else {
            let cur_deg = self.smooth_x.atan2(self.smooth_y).to_degrees();
            let jump_deg = wrap_angle_deg(raw_angle_deg - cur_deg).abs();

            let mut target_x = nx;
            let mut target_y = ny;
            let mut snap_flip = false;

            let alpha = if onset_detected && confidence >= 0.42 {
                self.candidate_streak = 0;
                snap_flip = jump_deg > 95.0;
                0.88
            } else if !self.last_estimate.active && confidence > 0.52 {
                self.candidate_streak = 0;
                snap_flip = jump_deg > 95.0;
                0.80
            } else if jump_deg > 26.0 {
                // Salto angular abrupto sem ataque: exige persistência de 3 janelas válidas antes de trocar,
                // e faz snap direto em inversões frente/trás (> 95°) para não varrer pelos lados (±90°).
                let cand_deg = self.candidate_x.atan2(self.candidate_y).to_degrees();
                let cand_diff = wrap_angle_deg(raw_angle_deg - cand_deg).abs();
                if !is_reverb_tail
                    && cand_diff < 24.0
                    && self.last_crest_ratio >= 0.35
                    && confidence >= 0.30
                {
                    self.candidate_streak = self.candidate_streak.saturating_add(1);
                    self.candidate_x = 0.6 * self.candidate_x + 0.4 * nx;
                    self.candidate_y = 0.6 * self.candidate_y + 0.4 * ny;
                } else if !is_reverb_tail && cand_diff >= 24.0 {
                    self.candidate_x = nx;
                    self.candidate_y = ny;
                    self.candidate_streak = 1;
                }
                if self.candidate_streak >= 3 {
                    let c_norm = (self.candidate_x * self.candidate_x
                        + self.candidate_y * self.candidate_y)
                        .sqrt()
                        .max(1e-9);
                    target_x = self.candidate_x / c_norm;
                    target_y = self.candidate_y / c_norm;
                    if jump_deg > 95.0 {
                        self.candidate_streak = 0;
                        snap_flip = true;
                        1.0
                    } else {
                        (0.30 + 0.25 * confidence).clamp(0.28, 0.55)
                    }
                } else {
                    0.015
                }
            } else {
                self.candidate_streak = 0;
                let crest_weight = self.last_crest_ratio.powi(2).clamp(0.08, 1.0);
                let mut a = (0.10 + 0.22 * confidence).clamp(0.08, 0.30) * crest_weight;
                if is_reverb_tail {
                    a *= 0.20;
                }
                a
            };

            if snap_flip {
                self.smooth_x = target_x;
                self.smooth_y = target_y;
            } else {
                self.smooth_x = (1.0 - alpha) * self.smooth_x + alpha * target_x;
                self.smooth_y = (1.0 - alpha) * self.smooth_y + alpha * target_y;
            }
            let norm = (self.smooth_x * self.smooth_x + self.smooth_y * self.smooth_y).sqrt();
            if norm > 1e-9 {
                self.smooth_x /= norm;
                self.smooth_y /= norm;
            }
        }

        let angle_deg = self.smooth_x.atan2(self.smooth_y).to_degrees();
        let est = TdoaEstimate {
            algorithm,
            angle_deg,
            raw_angle_deg,
            t12_us: t12 * 1e6,
            t13_us: t13 * 1e6,
            t23_us: t23 * 1e6,
            closure_err_us,
            confidence,
            srp_contrast,
            srp_polar,
            srp_energy_db,
            adaptive_floor_rms: self.noise_rms_floor,
            onset_detected,
            noise_weighted,
            active: true,
        };
        self.last_estimate = est.clone();
        est
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_delayed_impulse(angle_deg: f64, sr: u32, len: usize) -> [Vec<f32>; 3] {
        let delays = arrival_times_for_angle(angle_deg);
        let mut out = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
        let t0 = 0.012_f64;
        for c in 0..3 {
            for i in 0..len {
                let t = (i as f64) / (sr as f64) - delays[c] - t0;
                // Pacote de banda larga tipo palma / fala (soma de harmônicos janelados)
                let env = (-0.5 * (t / 0.0022).powi(2)).exp();
                let wave = (2.0 * PI * 650.0 * t).sin()
                    + 0.7 * (2.0 * PI * 1450.0 * t).cos()
                    + 0.5 * (2.0 * PI * 2700.0 * t).sin();
                out[c][i] = (8000.0 * env * wave) as f32;
            }
        }
        out
    }

    fn angular_diff(a: f64, b: f64) -> f64 {
        let mut d = (a - b) % 360.0;
        if d > 180.0 {
            d -= 360.0;
        }
        if d < -180.0 {
            d += 360.0;
        }
        d.abs()
    }

    #[test]
    fn test_tdoa_accuracy_all_quadrants() {
        let sr = 32000;
        for &algo in &[DoaAlgorithm::SrpPhat, DoaAlgorithm::GccPhatLinear] {
            for &target_deg in &[0.0, 45.0, 90.0, 135.0, 180.0, -45.0, -90.0, -135.0] {
                let mut engine = TdoaEngine::new(sr);
                let sigs = synthetic_delayed_impulse(target_deg, sr, engine.window_len());
                let est = engine.process_with_options(
                    &sigs[0],
                    &sigs[1],
                    &sigs[2],
                    sr,
                    50.0,
                    algo,
                    None,
                );
                assert!(est.active, "Esperava detecção ativa para {}° ({:?})", target_deg, algo);
                let err = angular_diff(est.raw_angle_deg, target_deg);
                assert!(
                    err < 1.2,
                    "Erro angular alto para {}° ({:?}): estimado={:.2}° (erro={:.2}°, closure={:.2}µs)",
                    target_deg,
                    algo,
                    est.raw_angle_deg,
                    err,
                    est.closure_err_us
                );
                assert_eq!(est.srp_polar.len(), SRP_POLAR_BINS);
            }
        }
    }

    #[test]
    fn test_srp_phat_robustness_under_corrupted_pair() {
        let sr = 32000;
        let target_deg = 60.0;
        let mut engine = TdoaEngine::new(sr);
        let sigs = synthetic_delayed_impulse(target_deg, sr, engine.window_len());

        // Executa uma medição normal para preencher os buffers FFT
        let _ = engine.process_with_options(
            &sigs[0],
            &sigs[1],
            &sigs[2],
            sr,
            50.0,
            DoaAlgorithm::SrpPhat,
            None,
        );

        // Simula corrupção severa de 1 par isolado (ex.: reflexão/eco falso dominando o par M2-M3 no extremo oposto)
        engine.cc_pairs[2].fill(0.0);
        engine.cc_pairs[2][2] = 0.95;

        let (srp_ang, srp_conf, srp_contrast, polar, _energy_db) = engine.compute_srp_phat(-20.0);
        let err_srp = angular_diff(srp_ang, target_deg);
        assert!(
            err_srp < 2.5,
            "SRP-PHAT deveria manter direção correta mesmo com 1 par corrompido (esperado={}°, obteve={:.2}°)",
            target_deg,
            srp_ang
        );
        assert!(srp_conf > 0.35);
        assert!(srp_contrast > 0.30);
        assert_eq!(polar.len(), SRP_POLAR_BINS);
    }

    fn directional_signal<F>(angle_deg: f64, sr: u32, len: usize, f: F) -> [Vec<f32>; 3]
    where
        F: Fn(f64) -> f64,
    {
        let delays = arrival_times_for_angle(angle_deg);
        let mut out = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
        for c in 0..3 {
            for i in 0..len {
                let t = (i as f64) / (sr as f64) - delays[c];
                out[c][i] = f(t) as f32;
            }
        }
        out
    }

    #[test]
    fn test_noise_weighted_srp_phat_ignores_dominant_machinery_noise() {
        use crate::spectral::{NoiseProfile, SpectralDenoiserChannel};

        let sr = 32000;
        let mut prof = NoiseProfile::new(sr);
        let mut ch = SpectralDenoiserChannel::new();
        prof.start_capture(0.8);

        // Simula ruído forte de máquina/esmerilhadeira a -110° em 2900–3500 Hz
        let mut cursor = 0usize;
        while prof.is_capturing() {
            let mut blk: Vec<f64> = (0..256)
                .map(|i| {
                    let t = ((cursor + i) as f64) / (sr as f64);
                    0.22 * (2.0 * PI * 3100.0 * t).sin() + 0.16 * (2.0 * PI * 3400.0 * t).cos()
                })
                .collect();
            cursor += 256;
            ch.process_block(&mut blk, &mut prof, true, false, false, 75.0, -22.0);
        }
        let noise_bins = prof.to_unit_power_bins().expect("Perfil deveria estar pronto");

        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();

        // Mistura máquina forte (-110°, banda ~3.1-3.4 kHz) + voz/palma mais fraca (+40°, banda ~650-1800 Hz)
        let machine = directional_signal(-110.0, sr, len, |t| {
            32768.0 * (0.22 * (2.0 * PI * 3100.0 * t).sin() + 0.16 * (2.0 * PI * 3400.0 * t).cos())
        });
        let target = directional_signal(40.0, sr, len, |t| {
            let env = (-0.5 * ((t - 0.012) / 0.003).powi(2)).exp();
            3500.0 * env * ((2.0 * PI * 720.0 * t).sin() + 0.8 * (2.0 * PI * 1450.0 * t).cos())
        });
        let mixed = [
            machine[0].iter().zip(&target[0]).map(|(a, b)| a + b).collect::<Vec<_>>(),
            machine[1].iter().zip(&target[1]).map(|(a, b)| a + b).collect::<Vec<_>>(),
            machine[2].iter().zip(&target[2]).map(|(a, b)| a + b).collect::<Vec<_>>(),
        ];

        let est = engine.process_with_options(
            &mixed[0],
            &mixed[1],
            &mixed[2],
            sr,
            22.0,
            DoaAlgorithm::SrpPhat,
            Some(&noise_bins),
        );
        assert!(est.active && est.noise_weighted);
        let err = angular_diff(est.raw_angle_deg, 40.0);
        assert!(
            err < 8.0,
            "SRP-PHAT ponderado por SNR deveria ignorar máquina a -110° e localizar alvo a +40° (obteve {:.2}°)",
            est.raw_angle_deg
        );
    }

    #[test]
    fn test_onset_precedence_and_adaptive_vad_in_reverberant_noise() {
        let sr = 32000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();

        // 1. Ruído estacionário alto de galpão (~1400 RMS): VAD adaptativo aprende o piso e silencia falsos disparos
        let mut last_idle = TdoaEstimate::default();
        for _ in 0..35 {
            let steady = directional_signal(0.0, sr, len, |t| {
                1980.0 * (2.0 * PI * 420.0 * t).sin()
            });
            last_idle = engine.process_with_options(
                &steady[0],
                &steady[1],
                &steady[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
        }
        assert!(
            !last_idle.active,
            "VAD adaptativo deveria suprimir ruído estacionário alto após adaptação (floor={:.1})",
            last_idle.adaptive_floor_rms
        );
        assert!(last_idle.adaptive_floor_rms > 900.0);

        // 2. Ataque impulsivo (onset) vindo de +50° acima do piso do galpão
        let onset_sig = synthetic_delayed_impulse(50.0, sr, len);
        let onset_est = engine.process_with_options(
            &onset_sig[0],
            &onset_sig[1],
            &onset_sig[2],
            sr,
            22.0,
            DoaAlgorithm::SrpPhat,
            None,
        );
        assert!(onset_est.active && onset_est.onset_detected);
        assert!(angular_diff(onset_est.angle_deg, 50.0) < 8.0);

        // 3. Cauda de eco mais fraca vindo de -90° logo após o impacto: precedência preserva direção próxima de +50°
        let echo_tail = directional_signal(-90.0, sr, len, |t| {
            let env = (-0.5 * ((t - 0.012) / 0.0025).powi(2)).exp();
            2600.0 * env * ((2.0 * PI * 680.0 * t).sin() + 0.7 * (2.0 * PI * 1500.0 * t).cos())
        });
        let after_echo = engine.process_with_options(
            &echo_tail[0],
            &echo_tail[1],
            &echo_tail[2],
            sr,
            22.0,
            DoaAlgorithm::SrpPhat,
            None,
        );
        assert!(!after_echo.onset_detected);
        assert!(
            angular_diff(after_echo.angle_deg, 50.0) < 35.0,
            "Cauda reverberante a -90° não deveria arrastar imediatamente a direção direta (+50° -> {:.1}°)",
            after_echo.angle_deg
        );
    }

    #[test]
    fn test_srp_energy_db_heatmap_levels_and_directionality() {
        let mut engine = TdoaEngine::new(16_000);
        let len = engine.window_len();
        let zeros = vec![0.0_f32; len];

        let silent = engine.process_with_options(
            &zeros,
            &zeros,
            &zeros,
            16_000,
            22.0,
            DoaAlgorithm::SrpPhat,
            None,
        );
        assert_eq!(silent.srp_energy_db.len(), SRP_POLAR_BINS);
        assert!(silent.srp_energy_db.iter().all(|&v| (v + 90.0).abs() < 0.1));

        // Fonte direcional forte em +45° (~ -12 dBFS pico por canal)
        let sig = synthetic_delayed_impulse(45.0, 16_000, len);
        let scaled = [
            sig[0].iter().map(|v| v * 4.0).collect::<Vec<f32>>(),
            sig[1].iter().map(|v| v * 4.0).collect::<Vec<f32>>(),
            sig[2].iter().map(|v| v * 4.0).collect::<Vec<f32>>(),
        ];
        let est = engine.process_with_options(
            &scaled[0],
            &scaled[1],
            &scaled[2],
            16_000,
            22.0,
            DoaAlgorithm::SrpPhat,
            None,
        );
        assert_eq!(est.srp_energy_db.len(), SRP_POLAR_BINS);
        assert!(est.srp_energy_db.iter().all(|v| v.is_finite() && *v >= -90.0 && *v <= 0.0));

        let mut best_bin = 0usize;
        let mut max_db = f32::NEG_INFINITY;
        let mut min_db = f32::INFINITY;
        for (idx, &db) in est.srp_energy_db.iter().enumerate() {
            if db > max_db {
                max_db = db;
                best_bin = idx;
            }
            if db < min_db {
                min_db = db;
            }
        }
        // Setores vão de -180° a +175° em passos de 5° -> bin 45 = +45°
        let bin_angle = ((best_bin as f64) * 5.0) - 180.0 + 2.5;
        assert!(
            angular_diff(bin_angle, 45.0) < 12.0,
            "Setor mais quente ({:.1}°) deveria apontar perto de +45°",
            bin_angle
        );
        assert!(
            max_db - min_db > 4.0,
            "Mapa de calor deveria ter contraste térmico entre fonte e setores opostos ({:.1} vs {:.1} dBFS)",
            max_db,
            min_db
        );
    }

    #[test]
    fn test_complex_modulated_voice_stability_with_reflections() {
        let sr = 32000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();
        let true_angle = 35.0_f64;
        let refl_angle = -120.0_f64;
        let dt_src_arr = arrival_times_for_angle(true_angle);
        let dt_ref_arr = arrival_times_for_angle(refl_angle);

        let mut angles = Vec::new();
        for frame in 0..10 {
            let mut ch = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
            // Simula som complexo de múltiplos harmônicos (voz/maquinário) com envelope variável
            // e um reflexo espúrio curto no frame 5
            let refl_gain = if frame == 5 { 0.55 } else { 0.22 };
            for c in 0..3 {
                let dt_src = dt_src_arr[c];
                let dt_ref = dt_ref_arr[c] + 0.0018;
                for i in 0..len {
                    let t = (frame * 240 + i) as f64 / (sr as f64);
                    let ts = t - dt_src;
                    let tr = t - dt_ref;
                    let mod_env = 0.65 + 0.35 * (2.0 * PI * 14.0 * t).sin();
                    let s_direct = mod_env
                        * (1200.0 * (2.0 * PI * 220.0 * ts).sin()
                            + 950.0 * (2.0 * PI * 440.0 * ts + 0.4).sin()
                            + 700.0 * (2.0 * PI * 880.0 * ts + 1.1).sin()
                            + 500.0 * (2.0 * PI * 1540.0 * ts + 2.0).sin()
                            + 350.0 * (2.0 * PI * 2800.0 * ts + 0.7).sin());
                    let s_refl = refl_gain
                        * (900.0 * (2.0 * PI * 440.0 * tr).sin()
                            + 650.0 * (2.0 * PI * 1540.0 * tr + 0.9).sin());
                    ch[c][i] = (s_direct + s_refl) as f32;
                }
            }
            let est = engine.process_with_options(
                &ch[0],
                &ch[1],
                &ch[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
            if frame >= 2 {
                angles.push(est.angle_deg);
            }
        }

        for &ang in &angles {
            let err = angular_diff(ang, true_angle);
            assert!(
                err < 6.0,
                "Seta de som complexo saltou para {:.1}° (esperado {:.1}°, erro {:.1}°)",
                ang,
                true_angle,
                err
            );
        }
    }

    #[test]
    fn test_front_back_discrimination_and_fast_switch_under_adaptive_noise() {
        let sr = 32000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();

        // Perfil LPF moderado (~ -59 dBFS nos graves/médios): não pode cegar a banda de voz frente/trás
        let mut quiet_lpf_noise = [1e-10_f64; STFT_BINS];
        for (b, slot) in quiet_lpf_noise.iter_mut().enumerate() {
            let f = (b as f64) * (sr as f64) / (STFT_N_FFT as f64);
            if f <= 1600.0 {
                *slot = 1.2e-6;
            }
        }

        let synth_speech = |az: f64, cos_el: f64, phase_frame: usize, amp: f64| {
            let dt = arrival_times_for_angle(az);
            let mut ch = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
            for c in 0..3 {
                let d = dt[c] * cos_el;
                for i in 0..len {
                    let t = (phase_frame * 240 + i) as f64 / (sr as f64);
                    let ts = t - d;
                    // Voz com formantes antes e depois do período de aliasing frente/trás (1638 Hz)
                    let val = amp
                        * (0.55 * (2.0 * PI * 540.0 * ts).sin()
                            + 0.45 * (2.0 * PI * 920.0 * ts + 0.3).sin()
                            + 1.00 * (2.0 * PI * 1620.0 * ts + 0.8).sin()
                            + 0.45 * (2.0 * PI * 2180.0 * ts + 1.4).sin()
                            + 0.35 * (2.0 * PI * 2550.0 * ts + 0.2).sin());
                    ch[c][i] = val as f32;
                }
            }
            ch
        };

        // Fase 1: Som contínuo vindo de Trás (180°)
        let mut est = TdoaEstimate::default();
        for f in 0..6 {
            let ch = synth_speech(180.0, 1.0, f, 1200.0);
            est = engine.process_with_options(
                &ch[0],
                &ch[1],
                &ch[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                Some(&quiet_lpf_noise),
            );
        }
        assert!(est.active);
        assert!(
            angular_diff(est.angle_deg, 180.0) < 8.0,
            "Esperado 180°, obteve {:.2}°",
            est.angle_deg
        );

        // Fase 2: Troca para Frente (0°) elevado a ~45° (sem novo pico forte de onset)
        let mut switched_front_within_4 = false;
        let mut passed_through_side_axis = false;
        for f in 6..12 {
            let ch = synth_speech(0.0, 0.72, f, 1100.0);
            est = engine.process_with_options(
                &ch[0],
                &ch[1],
                &ch[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                Some(&quiet_lpf_noise),
            );
            let d_side = est.angle_deg.abs();
            if d_side > 45.0 && d_side < 135.0 {
                passed_through_side_axis = true;
            }
            if f <= 9 && angular_diff(est.angle_deg, 0.0) < 8.0 {
                switched_front_within_4 = true;
            }
        }
        assert!(
            switched_front_within_4,
            "Deveria inverter 180° -> 0° em <= 4 frames (angle={:.2}°, raw={:.2}°)",
            est.angle_deg,
            est.raw_angle_deg
        );
        assert!(
            !passed_through_side_axis,
            "Inversão 180° <-> 0° não deveria varrer pelo eixo lateral (±90°)"
        );

        // Fase 3: Retorna para Trás (180°) e confirma troca rápida novamente
        let mut switched_back_within_4 = false;
        for f in 12..18 {
            let ch = synth_speech(180.0, 0.78, f, 1150.0);
            est = engine.process_with_options(
                &ch[0],
                &ch[1],
                &ch[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                Some(&quiet_lpf_noise),
            );
            if f <= 15 && angular_diff(est.angle_deg, 180.0) < 8.0 {
                switched_back_within_4 = true;
            }
        }
        assert!(
            switched_back_within_4,
            "Deveria inverter 0° -> 180° em <= 4 frames (angle={:.2}°)",
            est.angle_deg
        );
    }

    #[test]
    fn test_front_vs_back_pairs_and_elevated_sources() {
        let sr = 32000;
        for &(target_deg, cos_el) in &[
            (0.0_f64, 1.0_f64),
            (180.0, 1.0),
            (0.0, 0.67),
            (180.0, 0.67),
            (30.0, 0.78),
            (150.0, 0.78),
            (-30.0, 0.78),
            (-150.0, 0.78),
        ] {
            let mut engine = TdoaEngine::new(sr);
            let len = engine.window_len();
            let dt = arrival_times_for_angle(target_deg);
            let mut ch = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
            for c in 0..3 {
                let d = dt[c] * cos_el;
                for i in 0..len {
                    let ts = (i as f64) / (sr as f64) - d;
                    // Pico forte perto da frequência ambígua (1620 Hz) + harmônicos secundários mais baixos (-14 dB)
                    let val = 2000.0 * (2.0 * PI * 1620.0 * ts).sin()
                        + 420.0 * (2.0 * PI * 760.0 * ts + 0.5).sin()
                        + 420.0 * (2.0 * PI * 2260.0 * ts + 1.1).sin();
                    ch[c][i] = val as f32;
                }
            }
            let est = engine.process_with_options(
                &ch[0],
                &ch[1],
                &ch[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
            assert!(est.active, "Esperado detecção ativa para {:.0}° (cos_el={:.2})", target_deg, cos_el);
            let err = angular_diff(est.raw_angle_deg, target_deg);
            assert!(
                err < 6.0,
                "Frente/trás ambíguo em {:.0}° (cos_el={:.2}): obteve {:.2}° (erro {:.2}°)",
                target_deg,
                cos_el,
                est.raw_angle_deg,
                err
            );
        }
    }

    #[test]
    fn test_rotated_180_pcb_orientation_physical_order() {
        // Com a montagem rotacionada 180° (M1 na base 180°, M2 a -60°, M3 a +60°):
        // - Som vindo da Frente (0°): atinge M2/M3 primeiro e M1 por último (t12 > 0, t13 > 0)
        // - Som vindo de Trás (180°): atinge M1 primeiro e M2/M3 por último (t12 < 0, t13 < 0)
        // - Som vindo da Direita (+90°): atinge M3 primeiro e M2 por último (t23 > 0)
        // - Som vindo da Esquerda (-90°): atinge M2 primeiro e M3 por último (t23 < 0)
        let t_front = arrival_times_for_angle(0.0);
        assert!(t_front[0] > t_front[1] && t_front[0] > t_front[2]);

        let t_back = arrival_times_for_angle(180.0);
        assert!(t_back[0] < t_back[1] && t_back[0] < t_back[2]);

        let t_right = arrival_times_for_angle(90.0);
        assert!(t_right[2] < t_right[0] && t_right[0] < t_right[1]);

        let t_left = arrival_times_for_angle(-90.0);
        assert!(t_left[1] < t_left[0] && t_left[0] < t_left[2]);

        // Verifica sinais físicos de chegada (M1 na base 180°, M2 em -60°, M3 em +60°):
        // Som na Frente (0°) chega ~303 µs depois em M1 que em M2/M3 (t12 > 0, t13 > 0)
        // Som na Direita (+90°) chega ~353 µs depois em M2 que em M3 (t23 > 0)
        let sr = 32_000;
        for algo in [DoaAlgorithm::SrpPhat, DoaAlgorithm::GccPhatLinear] {
            for &target in &[0.0_f64, 90.0, 180.0, -90.0] {
                let mut engine = TdoaEngine::new(sr);
                let sigs = synthetic_delayed_impulse(target, sr, engine.window_len());
                let est = engine.process_with_options(
                    &sigs[0],
                    &sigs[1],
                    &sigs[2],
                    sr,
                    25.0,
                    algo,
                    None,
                );
                assert!(est.active);
                if target == 0.0 {
                    assert!(est.t12_us > 250.0 && est.t13_us > 250.0);
                } else if target == 180.0 {
                    assert!(est.t12_us < -250.0 && est.t13_us < -250.0);
                } else if target == 90.0 {
                    assert!(est.t23_us > 300.0);
                } else if target == -90.0 {
                    assert!(est.t23_us < -300.0);
                }
                assert!(
                    angular_diff(est.raw_angle_deg, target) < 2.0,
                    "{:?} divergiu para {:.0}°: obteve {:.2}°",
                    algo,
                    target,
                    est.raw_angle_deg
                );
            }
        }
    }
}
