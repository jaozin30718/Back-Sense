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

/// Modo físico de montagem da PCB no ambiente.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArrayMount {
    /// Placa deitada na horizontal (chão/mesa/teto): 0° aponta para Frente (`direction`) no plano XY.
    Horizontal,
    /// Placa em pé na vertical (parede/tripé): plano da PCB fica em pé; reconstrói azimute horizontal no semiplano frontal.
    Vertical,
}

impl Default for ArrayMount {
    fn default() -> Self {
        Self::Horizontal
    }
}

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

/// Escalas radiais (`cos(elevação)`) avaliadas no SRP-PHAT horizontal para fontes elevadas (0°, ~39°, ~56°).
const SRP_ELEV_SHELLS: [(f64, f64); 3] = [(1.0, 1.0), (0.78, 0.95), (0.56, 0.90)];

/// Ângulos de elevação avaliados no modo `ArrayMount::Vertical` (-65° a +65° em passos de 5°).
const SRP_VERT_ELEVS_DEG: [f64; 27] = [
    -65.0, -60.0, -55.0, -50.0, -45.0, -40.0, -35.0, -30.0, -25.0, -20.0, -15.0, -10.0, -5.0,
    0.0,
    5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0, 55.0, 60.0, 65.0,
];
const SRP_VERT_AZ_MIN: i32 = -90;
const SRP_VERT_AZ_MAX: i32 = 90;
const SRP_VERT_AZ_LEN: usize = (SRP_VERT_AZ_MAX - SRP_VERT_AZ_MIN + 1) as usize;

/// Calcula os atrasos teóricos de chegada `t_i` (em segundos, relativos ao centroide)
/// dado um vetor unitário projetado no plano da PCB (`s_right` em `+X` direita M2->M3, `s_top` em `-Y` topo 0°).
pub fn arrival_times_for_pcb_vec(s_right: f64, s_top: f64) -> [f64; 3] {
    // Vetor de propagação da onda (da fonte em direção ao arranjo) no sistema da PCB (+X Dir, +Y Sul)
    let kx = -s_right;
    let ky = s_top;
    let mut times = [0.0_f64; 3];
    for (i, pos) in MIC_POSITIONS.iter().enumerate() {
        let dx = pos[0] - ARRAY_CENTROID[0];
        let dy = pos[1] - ARRAY_CENTROID[1];
        times[i] = (dx * kx + dy * ky) / SOUND_SPEED;
    }
    times
}

/// Calcula os atrasos teóricos de chegada `t_i` (em segundos, relativos ao centroide)
/// para uma onda plana no plano da PCB chegando da direção `angle_deg` (`0°` = Topo, `+90°` = Direita).
pub fn arrival_times_for_angle(angle_deg: f64) -> [f64; 3] {
    let rad = angle_deg.to_radians();
    arrival_times_for_pcb_vec(rad.sin(), rad.cos())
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
    pub mount: ArrayMount,
    pub sector_180: bool,
    pub angle_deg: f64,
    pub raw_angle_deg: f64,
    pub elevation_deg: f64,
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
            mount: ArrayMount::Horizontal,
            sector_180: false,
            angle_deg: 0.0,
            raw_angle_deg: 0.0,
            elevation_deg: 0.0,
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

const PAIR_MAP: [(usize, usize); 3] = [(0, 1), (0, 2), (1, 2)];
/// Expoente PHAT-β (`0.75`): preserva resolução temporal sem amplificar excessivamente bins de baixa SNR.
const PHAT_BETA: f64 = 0.75;
const MSC_ALPHA_STEADY: f64 = 0.22;
const MSC_ALPHA_REVERB: f64 = 0.10;
const PF_NUM_PARTICLES: usize = 96;
/// Limite máximo de auto-compensação de viés temporal entre `I2S0` (`M1/M2`) e `I2S1` (`M3`) (~±2 amostras a 32 kHz).
const HW_OFFSET_MAX_S: f64 = 65.0e-6;
const HW_SECTORS: usize = 12;

/// Combina média aritmética, concordância 2-de-3 entre pares e concordância geométrica tripla
/// para suprimir lóbulos fantasmas preservando robustez caso 1 par sofra cancelamento.
#[inline]
fn score_srp_pairs(vals: [f64; 3], shell_w: f64) -> f64 {
    let arith = (vals[0] + vals[1] + vals[2]) / 3.0;
    let p0 = vals[0].max(0.0);
    let p1 = vals[1].max(0.0);
    let p2 = vals[2].max(0.0);
    let pair2 = ((p0 * p1 + p0 * p2 + p1 * p2) / 3.0).sqrt();
    const FLOOR: f64 = 0.02;
    let geom3 = ((p0 + FLOOR) * (p1 + FLOOR) * (p2 + FLOOR)).cbrt() - FLOOR;
    (0.30 * arith + 0.35 * pair2 + 0.35 * geom3) * shell_w
}

#[inline]
fn sample_cc_pos(cc: &[f64], pos: f64) -> f64 {
    let max_idx = cc.len().saturating_sub(2) as f64;
    let clamped = pos.clamp(0.0, max_idx);
    let i0 = clamped.floor() as usize;
    let frac = clamped - (i0 as f64);
    cc[i0] * (1.0 - frac) + cc[i0 + 1] * frac
}

/// Pré-computa `c * A^+ * [0, 1, 1]^T`: deslocamento do vetor de onda ao compensar viés em `M3`.
fn build_k3_offset_vec(pinv: &[[f64; 3]; 2]) -> [f64; 2] {
    [
        SOUND_SPEED * (pinv[0][1] + pinv[0][2]),
        SOUND_SPEED * (pinv[1][1] + pinv[1][2]),
    ]
}

/// Interpola linearmente qualquer mapa circular de 360° (`-180°..+179°`) em um ângulo arbitrário.
#[inline]
fn interp_grid_360(grid: &[f64; SRP_GRID_SIZE], angle_deg: f64) -> f64 {
    let wrapped = wrap_angle_deg(angle_deg);
    let pos = (wrapped + 180.0).rem_euclid(360.0);
    let g0 = (pos.floor() as usize) % SRP_GRID_SIZE;
    let g1 = (g0 + 1) % SRP_GRID_SIZE;
    let frac = pos - pos.floor();
    grid[g0] * (1.0 - frac) + grid[g1] * frac
}

/// Filtro de Partículas Circular (SIR) em `S^1` (`[-180°, 180°)`) acoplado diretamente ao mapa 360°.
struct CircularParticleFilter {
    initialized: bool,
    thetas_deg: [f64; PF_NUM_PARTICLES],
    vel_deg: [f64; PF_NUM_PARTICLES],
    weights: [f64; PF_NUM_PARTICLES],
    mode_deg: f64,
    mode_vel_deg: f64,
    innov_ema_deg: f64,
    rng_state: u64,
}

impl CircularParticleFilter {
    fn new() -> Self {
        Self {
            initialized: false,
            thetas_deg: [0.0; PF_NUM_PARTICLES],
            vel_deg: [0.0; PF_NUM_PARTICLES],
            weights: [1.0 / (PF_NUM_PARTICLES as f64); PF_NUM_PARTICLES],
            mode_deg: 0.0,
            mode_vel_deg: 0.0,
            innov_ema_deg: 0.0,
            rng_state: 0x9E37_79B9_7F4A_7C15,
        }
    }

    #[inline]
    fn next_u01(&mut self) -> f64 {
        self.rng_state = self
            .rng_state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let u = ((self.rng_state >> 11) as f64) * (1.0 / 9007199254740992.0);
        u.max(1e-12)
    }

    /// Amostra normal padrão aproximada (Irwin-Hall centrada) com variância unitária e sem alocações.
    #[inline]
    fn next_normal(&mut self) -> f64 {
        let s = self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01()
            + self.next_u01();
        s - 6.0
    }

    fn reset(&mut self) {
        self.initialized = false;
        self.mode_deg = 0.0;
        self.mode_vel_deg = 0.0;
        self.innov_ema_deg = 0.0;
    }

    /// Semeia a nuvem em torno de `center_deg`, reservando ~15% de partículas exploratórias no círculo.
    fn init_around(&mut self, center_deg: f64, spread_deg: f64) {
        let local_count = (PF_NUM_PARTICLES * 85) / 100;
        let uniform_w = 1.0 / (PF_NUM_PARTICLES as f64);
        self.thetas_deg[0] = wrap_angle_deg(center_deg);
        self.vel_deg[0] = 0.0;
        self.weights[0] = uniform_w;

        for i in 1..PF_NUM_PARTICLES {
            if i < local_count {
                let jitter = self.next_normal() * spread_deg;
                self.thetas_deg[i] = wrap_angle_deg(center_deg + jitter);
            } else {
                let u = self.next_u01();
                self.thetas_deg[i] = wrap_angle_deg(-180.0 + u * 360.0);
            }
            self.vel_deg[i] = 0.0;
            self.weights[i] = uniform_w;
        }
        self.mode_deg = wrap_angle_deg(center_deg);
        self.mode_vel_deg = 0.0;
        self.innov_ema_deg = 0.0;
        self.initialized = true;
    }

    /// Atualiza a crença circular usando o mapa espacial instantâneo (ou núcleo unipolar no modo linear)
    /// e retorna o ângulo estimado via média circular local no modo dominante.
    fn step(
        &mut self,
        inst_srp: Option<&[f64; SRP_GRID_SIZE]>,
        peak_deg: f64,
        confidence: f64,
        crest_ratio: f64,
        onset_detected: bool,
        allow_turn_reset: bool,
        is_reverb_tail: bool,
    ) -> f64 {
        let innov_raw = wrap_angle_deg(peak_deg - self.mode_deg);
        let hard_reset = !self.initialized;
        let mut is_moving = false;
        if hard_reset {
            self.init_around(peak_deg, 1.8);
        } else {
            if is_reverb_tail {
                self.innov_ema_deg *= 0.55;
            } else {
                let innov_clamped = innov_raw.clamp(-14.0, 14.0);
                self.innov_ema_deg = 0.48 * self.innov_ema_deg + 0.52 * innov_clamped;
            }
            // Só habilita rastreamento cinemático com velocidade quando há inovação consistente E alta confiança direcional
            is_moving = !is_reverb_tail
                && !onset_detected
                && self.innov_ema_deg.abs() >= 2.8
                && confidence >= 0.72;

            let (explore_count, explore_frac, peak_explore_count) = if is_reverb_tail {
                (2usize, 0.02_f64, 1usize)
            } else if allow_turn_reset && confidence >= 0.50 {
                // Após pausa longa, semeia mais partículas exploratórias no novo ataque sem apagar o histórico em 1 quadro
                let cnt = (PF_NUM_PARTICLES * 24) / 100;
                (cnt, 0.24, (cnt * 2 / 3).max(6).min(cnt))
            } else if onset_detected {
                if confidence >= 0.65 {
                    let cnt = (PF_NUM_PARTICLES * 16) / 100;
                    (cnt, 0.16, (cnt * 2 / 3).max(4).min(cnt))
                } else {
                    (5usize, 0.05, 3usize)
                }
            } else if confidence >= 0.68 {
                let cnt = (PF_NUM_PARTICLES * 10) / 100;
                (cnt, 0.10, (cnt / 2 + 2).min(cnt))
            } else if confidence >= 0.45 {
                (4usize, 0.04, 2usize)
            } else {
                (3usize, 0.025, 2usize)
            };
            let (sigma_pos, sigma_vel, vel_damp) = if is_reverb_tail {
                (0.28, 0.04, 0.35)
            } else if is_moving {
                (2.8, 0.90, 0.62)
            } else if confidence < 0.45 {
                (0.40, 0.04, 0.70)
            } else {
                (0.55, 0.06, 0.75)
            };

            // Pré-computa CDF discreta sobre os picos positivos do mapa SRP instantâneo para exploração multimodal
            let mut cdf = [0.0_f64; SRP_GRID_SIZE];
            let mut cdf_total = 0.0_f64;
            if let Some(grid) = inst_srp {
                let min_v = grid.iter().copied().fold(f64::INFINITY, f64::min);
                for g in 0..SRP_GRID_SIZE {
                    let e = (grid[g] - min_v).max(0.0).powi(2);
                    cdf_total += e;
                    cdf[g] = cdf_total;
                }
            }

            // Seleciona os `explore_count` índices de menor peso posterior para reciclagem exploratória
            let mut order: [usize; PF_NUM_PARTICLES] = core::array::from_fn(|i| i);
            order.sort_by(|&a, &b| self.weights[a].total_cmp(&self.weights[b]));

            let w_explore = explore_frac / (explore_count as f64);
            let mut surv_sum = 0.0_f64;
            for &idx in &order[explore_count..] {
                surv_sum += self.weights[idx];
            }
            let surv_scale = if surv_sum > 1e-12 {
                (1.0 - explore_frac) / surv_sum
            } else {
                (1.0 - explore_frac) / ((PF_NUM_PARTICLES - explore_count) as f64)
            };

            for (rank, &idx) in order.iter().enumerate() {
                if rank < explore_count {
                    if rank < peak_explore_count {
                        let jitter = self.next_normal() * 2.0;
                        self.thetas_deg[idx] = wrap_angle_deg(peak_deg + jitter);
                    } else if cdf_total > 1e-12 {
                        let target = self.next_u01() * cdf_total;
                        let g = cdf.partition_point(|&v| v < target).min(SRP_GRID_SIZE - 1);
                        let sub = self.next_u01() - 0.5;
                        self.thetas_deg[idx] = wrap_angle_deg(-180.0 + (g as f64) + sub);
                    } else {
                        self.thetas_deg[idx] = wrap_angle_deg(-180.0 + self.next_u01() * 360.0);
                    }
                    self.vel_deg[idx] = if is_moving {
                        self.mode_vel_deg * 0.5
                    } else {
                        0.0
                    };
                    self.weights[idx] = w_explore;
                } else {
                    let v_next = if is_reverb_tail {
                        vel_damp * self.vel_deg[idx]
                    } else if is_moving {
                        (vel_damp * self.vel_deg[idx]
                            + (1.0 - vel_damp) * self.mode_vel_deg
                            + self.next_normal() * sigma_vel)
                            .clamp(-8.0, 8.0)
                    } else {
                        (vel_damp * self.vel_deg[idx] + self.next_normal() * sigma_vel)
                            .clamp(-2.0, 2.0)
                    };
                    self.vel_deg[idx] = v_next;
                    self.thetas_deg[idx] =
                        wrap_angle_deg(self.thetas_deg[idx] + v_next + self.next_normal() * sigma_pos);
                    self.weights[idx] = if surv_sum > 1e-12 {
                        self.weights[idx] * surv_scale
                    } else {
                        surv_scale
                    };
                }
            }
        }

        // Etapa de verossimilhança sobre `inst_srp` (ou núcleo de von Mises no modo linear GCC)
        let mut raw_likes = [0.0_f64; PF_NUM_PARTICLES];
        let mut like_max = f64::NEG_INFINITY;
        let mut like_min = f64::INFINITY;
        for (i, slot) in raw_likes.iter_mut().enumerate() {
            let v = match inst_srp {
                Some(grid) => interp_grid_360(grid, self.thetas_deg[i]),
                None => {
                    let d_rad = wrap_angle_deg(self.thetas_deg[i] - peak_deg).to_radians();
                    0.5 * (1.0 + d_rad.cos())
                }
            };
            *slot = v;
            if v > like_max {
                like_max = v;
            }
            if v < like_min {
                like_min = v;
            }
        }

        let span_norm = if inst_srp.is_some() {
            (like_max - like_min).max(0.14)
        } else {
            1.0
        };
        let crest_factor = crest_ratio.powf(1.5).clamp(0.25, 1.0);
        // Ganho bayesiano quadrático em confiança: quadros reverberantes/ambíguos têm precisão baixa e quase não deslocam a nuvem
        let mut kappa = if hard_reset {
            6.5
        } else {
            (0.35 + 4.10 * confidence * confidence) * crest_factor
        };
        if is_reverb_tail {
            kappa *= 0.12;
        }

        let mut log_w = [0.0_f64; PF_NUM_PARTICLES];
        let mut max_log_w = f64::NEG_INFINITY;
        for i in 0..PF_NUM_PARTICLES {
            let delta = ((raw_likes[i] - like_max) / span_norm).clamp(-1.5, 0.0);
            let lw = self.weights[i].max(1e-12).ln() + kappa * delta;
            log_w[i] = lw;
            if lw > max_log_w {
                max_log_w = lw;
            }
        }

        let mut sum_w = 0.0_f64;
        for i in 0..PF_NUM_PARTICLES {
            let w = (log_w[i] - max_log_w).exp();
            self.weights[i] = w;
            sum_w += w;
        }
        let inv_sum = 1.0 / sum_w.max(1e-18);
        let mut sum_w_sq = 0.0_f64;
        for w in &mut self.weights {
            *w *= inv_sum;
            sum_w_sq += (*w) * (*w);
        }

        let prev_mode = self.mode_deg;
        let est_deg = self.local_mode_mean_deg();
        let step_shift = wrap_angle_deg(est_deg - prev_mode);
        if hard_reset || step_shift.abs() > 25.0 {
            self.mode_vel_deg = 0.0;
        } else if is_reverb_tail {
            self.mode_vel_deg *= 0.35;
        } else if is_moving && step_shift.abs() <= 16.0 {
            self.mode_vel_deg = (0.38 * self.mode_vel_deg + 0.62 * step_shift).clamp(-7.5, 7.5);
        } else {
            // Regime estacionário: amortece velocidade residual para evitar oscilação auto-alimentada por ruído
            self.mode_vel_deg *= 0.65;
        }

        // Reamostragem sistemática quando N_eff < 55% de N
        let n_eff = 1.0 / sum_w_sq.max(1e-12);
        if n_eff < 0.55 * (PF_NUM_PARTICLES as f64) {
            self.systematic_resample();
        }

        self.mode_deg = est_deg;
        est_deg
    }

    /// Extrai a média circular dentro do cluster do modo dominante (`±26°`), evitando cancelamentos antipodais (ex.: `180°` vs `0°`).
    fn local_mode_mean_deg(&self) -> f64 {
        let mut best_i = 0usize;
        let mut best_mass = f64::NEG_INFINITY;
        for i in 0..PF_NUM_PARTICLES {
            let ti = self.thetas_deg[i];
            let mut mass = 0.0_f64;
            for j in 0..PF_NUM_PARTICLES {
                let d = wrap_angle_deg(self.thetas_deg[j] - ti).abs();
                if d <= 24.0 {
                    mass += self.weights[j] * (1.0 - d / 28.0);
                }
            }
            if mass > best_mass {
                best_mass = mass;
                best_i = i;
            }
        }

        let center = self.thetas_deg[best_i];
        let mut sx = 0.0_f64;
        let mut sy = 0.0_f64;
        for j in 0..PF_NUM_PARTICLES {
            let d = wrap_angle_deg(self.thetas_deg[j] - center).abs();
            if d <= 26.0 {
                let rad = self.thetas_deg[j].to_radians();
                sx += self.weights[j] * rad.sin();
                sy += self.weights[j] * rad.cos();
            }
        }
        if sx.abs() > 1e-12 || sy.abs() > 1e-12 {
            sx.atan2(sy).to_degrees()
        } else {
            center
        }
    }

    fn systematic_resample(&mut self) {
        let n_f = PF_NUM_PARTICLES as f64;
        let step = 1.0 / n_f;
        let start = self.next_u01() * step;
        let mut cdf = [0.0_f64; PF_NUM_PARTICLES];
        let mut acc = 0.0_f64;
        for (i, &w) in self.weights.iter().enumerate() {
            acc += w;
            cdf[i] = acc;
        }
        cdf[PF_NUM_PARTICLES - 1] = 1.0;

        let mut new_thetas = [0.0_f64; PF_NUM_PARTICLES];
        let mut new_vels = [0.0_f64; PF_NUM_PARTICLES];
        let mut j = 0usize;
        for i in 0..PF_NUM_PARTICLES {
            let u = start + (i as f64) * step;
            while j + 1 < PF_NUM_PARTICLES && cdf[j] < u {
                j += 1;
            }
            new_thetas[i] = self.thetas_deg[j];
            new_vels[i] = self.vel_deg[j];
        }
        self.thetas_deg = new_thetas;
        self.vel_deg = new_vels;
        self.weights.fill(step);
    }
}

/// Motor MSC-SRP-PHAT & PHAT-β com Filtro de Partículas Circular reutilizável sem alocações no caminho crítico.
pub struct TdoaEngine {
    sample_rate: u32,
    mount: ArrayMount,
    sector_180: bool,
    window_len: usize,
    n_fft: usize,
    interp: usize,
    max_shift: usize,
    hann: Vec<f64>,
    hann_sum: f64,
    fft_fwd: Arc<dyn Fft<f64>>,
    fft_inv: Arc<dyn Fft<f64>>,
    pinv: [[f64; 3]; 2],
    k3_vec: [f64; 2],
    spec_bufs: [Vec<Complex<f64>>; 3],
    welch_auto: [Vec<f64>; 3],
    welch_cross: [Vec<Complex<f64>>; 3],
    welch_sub_len: usize,
    sub_hann: Vec<f64>,
    sub_hann_sum: f64,
    welch_num_sub: usize,
    csd_auto: [Vec<f64>; 3],
    csd_cross: [Vec<Complex<f64>>; 3],
    msc_pairs: [Vec<f64>; 3],
    csd_valid: bool,
    hw_offset_m3_s: f64,
    hw_sector_counts: [u32; HW_SECTORS],
    hw_sector_taus: [[f64; 3]; HW_SECTORS],
    auto_noise_pow: Vec<f64>,
    auto_noise_init: bool,
    bin_weights: Vec<f64>,
    cross_buf: Vec<Complex<f64>>,
    cc_pairs: [Vec<f64>; 3],
    srp_lut_shells: [Vec<SrpSteeringEntry>; 3],
    srp_lut_vertical: Vec<Vec<SrpSteeringEntry>>,
    inst_srp_grid: [f64; SRP_GRID_SIZE],
    inst_angle_deg: f64,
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
    steady_rms_streak: u16,
    rms_smooth_env: f64,
    rms_win_min: f64,
    rms_win_max: f64,
    rms_win_prev_min: f64,
    rms_win_frames: u16,
    last_low_mod_noise: bool,
    last_med_coh: f64,
    inactive_streak: u16,
    vad_frames_seen: u32,
    conf_ema: f64,
    conf_init: bool,
    particle_filter: CircularParticleFilter,
    last_estimate: TdoaEstimate,
}

impl TdoaEngine {
    /// Cria um motor DOA (MSC-SRP-PHAT + PHAT-β / GCC-PHAT) configurado para `sample_rate` Hz.
    pub fn new(sample_rate: u32) -> Self {
        let pinv = build_pseudoinverse();
        let k3_vec = build_k3_offset_vec(&pinv);
        let mut engine = Self {
            sample_rate: 0,
            mount: ArrayMount::Horizontal,
            sector_180: false,
            window_len: 0,
            n_fft: 0,
            interp: 16,
            max_shift: 0,
            hann: Vec::new(),
            hann_sum: 1.0,
            fft_fwd: FftPlanner::new().plan_fft_forward(2048),
            fft_inv: FftPlanner::new().plan_fft_inverse(2048 * 16),
            pinv,
            k3_vec,
            spec_bufs: [Vec::new(), Vec::new(), Vec::new()],
            welch_auto: [Vec::new(), Vec::new(), Vec::new()],
            welch_cross: [Vec::new(), Vec::new(), Vec::new()],
            welch_sub_len: 0,
            sub_hann: Vec::new(),
            sub_hann_sum: 1.0,
            welch_num_sub: 1,
            csd_auto: [Vec::new(), Vec::new(), Vec::new()],
            csd_cross: [Vec::new(), Vec::new(), Vec::new()],
            msc_pairs: [Vec::new(), Vec::new(), Vec::new()],
            csd_valid: false,
            hw_offset_m3_s: 0.0,
            hw_sector_counts: [0; HW_SECTORS],
            hw_sector_taus: [[0.0; 3]; HW_SECTORS],
            auto_noise_pow: Vec::new(),
            auto_noise_init: false,
            bin_weights: Vec::new(),
            cross_buf: Vec::new(),
            cc_pairs: [Vec::new(), Vec::new(), Vec::new()],
            srp_lut_shells: [
                Vec::with_capacity(SRP_GRID_SIZE),
                Vec::with_capacity(SRP_GRID_SIZE),
                Vec::with_capacity(SRP_GRID_SIZE),
            ],
            srp_lut_vertical: (0..SRP_VERT_ELEVS_DEG.len())
                .map(|_| Vec::with_capacity(SRP_VERT_AZ_LEN))
                .collect(),
            inst_srp_grid: [0.0; SRP_GRID_SIZE],
            inst_angle_deg: 0.0,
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
            steady_rms_streak: 0,
            rms_smooth_env: 0.0,
            rms_win_min: 0.0,
            rms_win_max: 0.0,
            rms_win_prev_min: 0.0,
            rms_win_frames: 0,
            last_low_mod_noise: false,
            last_med_coh: 0.85,
            inactive_streak: 0,
            vad_frames_seen: 0,
            conf_ema: 0.0,
            conf_init: false,
            particle_filter: CircularParticleFilter::new(),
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
        let half_fft = self.n_fft / 2;
        for auto in &mut self.welch_auto {
            auto.resize(half_fft, 0.0);
            auto.fill(0.0);
        }
        for cross in &mut self.welch_cross {
            cross.resize(half_fft, Complex::new(0.0, 0.0));
            cross.fill(Complex::new(0.0, 0.0));
        }
        self.welch_sub_len = 0;
        self.welch_num_sub = 1;
        for auto in &mut self.csd_auto {
            auto.resize(half_fft, 0.0);
            auto.fill(0.0);
        }
        for cross in &mut self.csd_cross {
            cross.resize(half_fft, Complex::new(0.0, 0.0));
            cross.fill(Complex::new(0.0, 0.0));
        }
        for msc in &mut self.msc_pairs {
            msc.resize(half_fft, 1.0);
            msc.fill(1.0);
        }
        self.csd_valid = false;
        self.hw_offset_m3_s = 0.0;
        self.hw_sector_counts.fill(0);
        self.hw_sector_taus = [[0.0; 3]; HW_SECTORS];
        self.auto_noise_pow.resize(half_fft, 0.0);
        self.auto_noise_pow.fill(0.0);
        self.auto_noise_init = false;
        self.bin_weights.resize(half_fft, 1.0);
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

        // Pré-calcula LUT hemisférica 3D para montagem vertical (azimute -90°..+90° x 13 elevações -66°..+66°)
        for (e_idx, &elev_deg) in SRP_VERT_ELEVS_DEG.iter().enumerate() {
            let lut = &mut self.srp_lut_vertical[e_idx];
            lut.clear();
            let er = elev_deg.to_radians();
            let cos_el = er.cos();
            let s_top = er.sin();
            for az in SRP_VERT_AZ_MIN..=SRP_VERT_AZ_MAX {
                let ar = (az as f64).to_radians();
                let s_right = cos_el * ar.sin();
                let t = arrival_times_for_pcb_vec(s_right, s_top);
                let taus = [t[0] - t[1], t[0] - t[2], t[1] - t[2]];
                let mut idx0 = [0usize; 3];
                let mut frac = [0.0_f64; 3];
                for p in 0..3 {
                    let pos = ((self.max_shift as f64) + taus[p] * scale).clamp(0.0, max_idx);
                    let i0 = pos.floor() as usize;
                    idx0[p] = i0;
                    frac[p] = pos - (i0 as f64);
                }
                lut.push(SrpSteeringEntry { idx0, frac });
            }
        }
    }

    pub fn set_mount(&mut self, mount: ArrayMount) {
        if self.mount != mount {
            self.mount = mount;
            self.srp_grid_valid = false;
            self.srp_grid.fill(0.0);
            self.inst_flip_streak = 0;
            self.conf_init = false;
            self.inactive_streak = 0;
            self.particle_filter.reset();
            self.last_estimate.mount = mount;
            self.last_estimate.elevation_deg = 0.0;
        }
    }

    pub fn set_sector_180(&mut self, enabled: bool) {
        if self.sector_180 != enabled {
            self.sector_180 = enabled;
            self.last_estimate.sector_180 = enabled;
            if enabled && self.last_estimate.angle_deg.abs() > 95.0 {
                self.srp_grid_valid = false;
                self.inst_flip_streak = 0;
                self.conf_init = false;
                self.particle_filter.reset();
            }
        }
    }

    #[allow(dead_code)]
    pub fn window_len(&self) -> usize {
        self.window_len
    }

    #[allow(dead_code)]
    pub fn hw_offset_m3_us(&self) -> f64 {
        self.hw_offset_m3_s * 1e6
    }

    #[inline]
    fn norm_scale_sq(&self) -> f64 {
        (2.0 / (32768.0 * self.hann_sum.max(1.0))).powi(2)
    }

    #[inline]
    fn avg_bin_pow(&self, k: usize, norm_scale_sq: f64) -> f64 {
        let avg_raw =
            (self.welch_auto[0][k] + self.welch_auto[1][k] + self.welch_auto[2][k]) / 3.0;
        avg_raw * norm_scale_sq
    }

    /// Calcula auto-espectros e espectros cruzados via Welch WOLA em 3 sub-janelas superpostas
    /// (ou janela única em buffers curtos), priorizando frentes de onda diretas (efeito Haas intra-bloco).
    fn compute_welch_csd(&mut self, inputs: [&[f32]; 3], means: [f64; 3], onset_detected: bool) {
        let len = inputs[0].len();
        let half_fft = self.n_fft / 2;
        let (sub_len, offsets_buf, n_sub) = if len >= 512 {
            let sl = (len / 2).max(256).min(len);
            let mid = (len - sl) / 2;
            (sl, [0, mid, len - sl], 3usize)
        } else {
            (len, [0, 0, 0], 1usize)
        };
        self.welch_num_sub = n_sub;

        if sub_len != self.welch_sub_len {
            self.sub_hann = (0..sub_len)
                .map(|i| {
                    let denom = (sub_len - 1).max(1) as f64;
                    0.5 * (1.0 - (2.0 * PI * (i as f64) / denom).cos())
                })
                .collect();
            self.sub_hann_sum = self.sub_hann.iter().sum::<f64>().max(1.0);
            self.welch_sub_len = sub_len;
        }

        let mut sub_weights = [1.0_f64, 0.0, 0.0];
        if n_sub > 1 {
            let mut sub_rms = [0.0_f64; 3];
            let mut max_sub_rms = 0.0_f64;
            for (w_idx, &off) in offsets_buf[..n_sub].iter().enumerate() {
                let mut sq = 0.0_f64;
                for c in 0..3 {
                    let ch = &inputs[c][off..off + sub_len];
                    let mean = means[c];
                    for &v in ch {
                        let d = (v as f64) - mean;
                        sq += d * d;
                    }
                }
                let rms = (sq / ((3 * sub_len) as f64)).sqrt();
                sub_rms[w_idx] = rms;
                if rms > max_sub_rms {
                    max_sub_rms = rms;
                }
            }
            let mut w_sum = 0.0_f64;
            for w_idx in 0..n_sub {
                let mut w = (sub_rms[w_idx] / max_sub_rms.max(1e-9)).powf(0.9).max(0.05);
                if onset_detected && w_idx + 1 < n_sub && sub_rms[w_idx] >= 0.70 * max_sub_rms {
                    w *= 1.25;
                }
                sub_weights[w_idx] = w;
                w_sum += w;
            }
            let inv_w = 1.0 / w_sum.max(1e-12);
            for w in &mut sub_weights[..n_sub] {
                *w *= inv_w;
            }
        }

        for auto in &mut self.welch_auto {
            auto[..half_fft].fill(0.0);
        }
        for cross in &mut self.welch_cross {
            cross[..half_fft].fill(Complex::new(0.0, 0.0));
        }

        let power_scale = (self.hann_sum / self.sub_hann_sum.max(1.0)).powi(2);
        for (w_idx, &off) in offsets_buf[..n_sub].iter().enumerate() {
            let w_sub = sub_weights[w_idx];
            if w_sub <= 1e-9 {
                continue;
            }
            for c in 0..3 {
                self.spec_bufs[c].fill(Complex::new(0.0, 0.0));
                let mean = means[c];
                let ch = &inputs[c][off..off + sub_len];
                for i in 0..sub_len {
                    self.spec_bufs[c][i] =
                        Complex::new(((ch[i] as f64) - mean) * self.sub_hann[i], 0.0);
                }
                self.fft_fwd.process(&mut self.spec_bufs[c]);
            }

            let ws = w_sub * power_scale;
            for c in 0..3 {
                for k in 1..half_fft {
                    self.welch_auto[c][k] += self.spec_bufs[c][k].norm_sqr() * ws;
                }
            }
            for (pair_idx, &(i, j)) in PAIR_MAP.iter().enumerate() {
                for k in 1..half_fft {
                    let p_ij = self.spec_bufs[i][k] * self.spec_bufs[j][k].conj();
                    self.welch_cross[pair_idx][k] += p_ij * ws;
                }
            }
        }
    }

    /// Converte coerência quadrática de magnitude (`gamma^2` em `[0, 1]`) em ganho espectral para o SRP/GCC
    /// compensando o viés de amostragem finita (~0.36 para 3 sub-janelas Welch) em ruído difuso.
    #[inline]
    fn msc_to_weight(msc: f64) -> f64 {
        0.02 + 0.98 * ((msc - 0.36) / 0.56).clamp(0.0, 1.0).powf(1.35)
    }

    /// Atualiza espectros médios (`G_ii`, `G_ij`) e calcula a Coerência Quadrática de Magnitude (`MSC`).
    fn update_csd_and_msc(&mut self, alpha: f64) {
        let half_fft = self.n_fft / 2;
        let a = if !self.csd_valid {
            1.0
        } else {
            alpha.clamp(0.05, 1.0)
        };
        let one_minus_a = 1.0 - a;
        let reset = a >= 0.9999;

        for c in 0..3 {
            for k in 1..half_fft {
                let p_auto = self.welch_auto[c][k];
                self.csd_auto[c][k] = if reset {
                    p_auto
                } else {
                    one_minus_a * self.csd_auto[c][k] + a * p_auto
                };
            }
        }

        let single_win_reset = reset && self.welch_num_sub < 2;
        for (pair_idx, &(i, j)) in PAIR_MAP.iter().enumerate() {
            for k in 1..half_fft {
                let p_ij = self.welch_cross[pair_idx][k];
                let g_ij = if reset {
                    p_ij
                } else {
                    self.csd_cross[pair_idx][k] * one_minus_a + p_ij * a
                };
                self.csd_cross[pair_idx][k] = g_ij;

                let denom = self.csd_auto[i][k] * self.csd_auto[j][k];
                self.msc_pairs[pair_idx][k] = if single_win_reset {
                    1.0
                } else if denom > 1e-24 {
                    (g_ij.norm_sqr() / denom).clamp(0.0, 1.0)
                } else {
                    0.0
                };
            }
        }
        self.csd_valid = true;
    }

    /// Aprende automaticamente por nó o espectro de ruído estacionário durante janelas de piso/silêncio,
    /// protegendo os bins contra contaminação por fala ou transientes impulsivos.
    fn update_auto_noise_floor(
        &mut self,
        max_rms: f64,
        adaptive_thresh: f64,
        onset_detected: bool,
        is_reverb_tail: bool,
        is_steady_rms: bool,
    ) {
        if onset_detected || is_reverb_tail {
            return;
        }
        let in_idle_floor = max_rms < adaptive_thresh;
        if !in_idle_floor && !self.auto_noise_init {
            return;
        }

        let half_fft = self.n_fft / 2;
        let scale_sq = self.norm_scale_sq();

        if !self.auto_noise_init {
            if !is_steady_rms {
                return;
            }
            for k in 1..half_fft {
                self.auto_noise_pow[k] = self.avg_bin_pow(k, scale_sq);
            }
            self.auto_noise_init = true;
            return;
        }

        for k in 1..half_fft {
            let sig_pow = self.avg_bin_pow(k, scale_sq);
            let cur = self.auto_noise_pow[k];
            let rate = if sig_pow < cur {
                if in_idle_floor { 0.22 } else { 0.05 }
            } else if in_idle_floor {
                if is_steady_rms && sig_pow <= 2.5 * cur.max(1e-7) {
                    0.08
                } else if is_steady_rms {
                    0.003
                } else {
                    0.0
                }
            } else {
                0.0
            };
            if rate > 0.0 {
                self.auto_noise_pow[k] = (1.0 - rate) * cur + rate * sig_pow;
            }
        }
    }

    /// Atualiza `bin_weights` fundindo o perfil capturado (`noise_bins`) e o piso espectral automático por nó (`auto_noise_pow`),
    /// atenuando apenas bandas com ruído estacionário intenso (ex.: maquinário de galpão) sem distorcer bandas silenciosas ou filtradas por LPF.
    fn update_bin_weights(&mut self, noise_bins: Option<&[f64; STFT_BINS]>) -> (bool, usize) {
        let half_fft = self.n_fft / 2;
        self.bin_weights[..half_fft].fill(1.0);

        let fs = self.sample_rate as f64;
        let f_min = 240.0;
        let f_max = 4800.0_f64.min(0.42 * fs);

        let user_max_noise = noise_bins
            .map(|nb| nb.iter().copied().fold(0.0_f64, f64::max))
            .unwrap_or(0.0);
        let auto_max_noise = if self.auto_noise_init {
            self.auto_noise_pow[1..half_fft]
                .iter()
                .copied()
                .fold(0.0_f64, f64::max)
        } else {
            0.0
        };

        // Só aplica supressão espectral se o perfil capturado/aprendido tiver energia estacionária real (> -54.6 dBFS, evita atenuar sala calma ~30 dB)
        let user_gate = (0.06 * user_max_noise).max(3.5e-6);
        let user_active = noise_bins.is_some() && user_max_noise >= user_gate;
        let auto_gate = (0.06 * auto_max_noise).max(3.5e-6);
        let auto_active = self.auto_noise_init && auto_max_noise >= auto_gate;
        let (active_gate, max_noise_ref) = match (user_active, auto_active) {
            (true, true) => (user_gate.min(auto_gate), user_max_noise.max(auto_max_noise)),
            (true, false) => (user_gate, user_max_noise),
            (false, true) => (auto_gate, auto_max_noise),
            (false, false) => return (false, 0),
        };
        let clean_band_gate = (0.008 * max_noise_ref).max(3.5 * 3.5e-6);

        let norm_scale_sq = self.norm_scale_sq();
        let bin_ratio = (STFT_N_FFT as f64) / (self.n_fft as f64);
        let mut high_snr_bins = 0usize;

        for k in 1..half_fft {
            let freq = (k as f64) * fs / (self.n_fft as f64);
            if freq < f_min || freq > f_max {
                continue;
            }
            let user_p = if let (true, Some(nb)) = (user_active, noise_bins) {
                let b_center = ((k as f64) * bin_ratio).round() as usize;
                let b_lo = b_center.saturating_sub(1);
                let b_hi = (b_center + 1).min(STFT_BINS - 1);
                let mut peak = 1e-11_f64;
                for b in b_lo..=b_hi {
                    if nb[b] > peak {
                        peak = nb[b];
                    }
                }
                peak
            } else {
                0.0
            };
            let auto_p = if auto_active {
                self.auto_noise_pow[k]
            } else {
                0.0
            };
            let noise_p = user_p.max(auto_p);
            let sig_pow = self.avg_bin_pow(k, norm_scale_sq);

            // Apenas atenua bins onde existe ruído estacionário forte (evita que LPF em DspEngine engane o TDOA)
            if noise_p > active_gate {
                let snr = (sig_pow / noise_p).max(0.0);
                self.bin_weights[k] = ((snr - 1.5) / (snr + 1.0)).clamp(0.08, 1.0);
            } else if sig_pow > clean_band_gate && sig_pow > 6.0 * noise_p {
                high_snr_bins += 1;
            }
        }

        (true, high_snr_bins)
    }

    /// Calcula a curva MSC + PHAT-β normalizada `[-1..1]` em `cc_pairs[pair_idx]` usando `welch_cross`
    /// e retorna `(tau_segundos, coerência_pico)`.
    fn gcc_phat_pair(&mut self, pair_idx: usize) -> (f64, f64) {
        let n_fft = self.n_fft;
        let n_ifft = n_fft * self.interp;
        let half_fft = n_fft / 2;
        let fs = self.sample_rate as f64;
        let f_min = 240.0;
        let f_max = 4800.0_f64.min(0.42 * fs);

        self.cross_buf.fill(Complex::new(0.0, 0.0));
        // Em quadros estáveis com baixa coerência média (sala ruidosa), mistura CSD temporal para cortar variância;
        // em ataques ou sinais limpos/móveis preserva welch_cross puro (latência zero de fase).
        let csd_blend = if !self.last_onset && self.csd_valid && self.last_med_coh < 0.68 {
            ((0.68 - self.last_med_coh) / 0.30).clamp(0.0, 0.45)
        } else {
            0.0
        };
        let welch_w = 1.0 - csd_blend;

        // 1ª passagem: mede energia máxima na banda sem aliasing espacial (240..1550 Hz, onde d=12cm < lambda/2),
        // na banda total e a coerência espectral média para adaptar PHAT-β ao SNR do ambiente.
        let mut max_unaliased_eff = 0.0_f64;
        let mut max_eff_mag = 0.0_f64;
        let mut max_raw_mag = 0.0_f64;
        let mut msc_num = 0.0_f64;
        let mut msc_den = 0.0_f64;
        for k in 1..half_fft {
            let freq = (k as f64) * fs / (n_fft as f64);
            if freq < f_min || freq > f_max {
                continue;
            }
            let prod = if csd_blend > 0.0 {
                self.welch_cross[pair_idx][k] * welch_w + self.csd_cross[pair_idx][k] * csd_blend
            } else {
                self.welch_cross[pair_idx][k]
            };
            let mag = prod.norm();
            if mag > max_raw_mag {
                max_raw_mag = mag;
            }
            let msc_k = self.msc_pairs[pair_idx][k];
            let w_msc = Self::msc_to_weight(msc_k);
            let eff = mag * self.bin_weights[k] * w_msc;
            msc_num += eff * msc_k;
            msc_den += eff;
            if eff > max_eff_mag {
                max_eff_mag = eff;
            }
            if freq <= 1550.0 && eff > max_unaliased_eff {
                max_unaliased_eff = eff;
            }
        }
        let avg_msc = if msc_den > 1e-12 {
            (msc_num / msc_den).clamp(0.0, 1.0)
        } else {
            0.5
        };
        // Em salas ruidosas (baixa coerência média), recua PHAT-β e eleva regularização para não amplificar bins de ruído
        let clean_frac = ((avg_msc - 0.42) / 0.38).clamp(0.0, 1.0);
        let eff_beta = 0.46 + (PHAT_BETA - 0.46) * clean_frac;
        let rel_cut = 0.020 - 0.016 * clean_frac;
        let reg = ((0.045 - 0.030 * clean_frac) * max_raw_mag).max(1e-12);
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
            let prod = if csd_blend > 0.0 {
                self.welch_cross[pair_idx][k] * welch_w + self.csd_cross[pair_idx][k] * csd_blend
            } else {
                self.welch_cross[pair_idx][k]
            };
            let mag = prod.norm();
            if mag <= 1e-12 {
                continue;
            }
            let w_msc = Self::msc_to_weight(self.msc_pairs[pair_idx][k]);
            let rel_eff = (mag * self.bin_weights[k] * w_msc * inv_max_eff).clamp(0.0, 1.0);
            if rel_eff < rel_cut {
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
            // Ponderação parcial PHAT-β adaptativa combinada à coerência MSC e supressão de ruído estacionário
            let w_phat_beta = rel_eff.powf(1.0 - eff_beta);
            let w_total = self.bin_weights[k] * w_msc * w_band * w_phat_beta;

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

        // Busca pico de correlação positiva dentro do limite físico + folga de viés I2S nos pares com M3
        let phys_limit_s = if pair_idx == 0 {
            0.000375
        } else {
            0.000375 + HW_OFFSET_MAX_S
        };
        let phys_max_shift = ((phys_limit_s * fs * (self.interp as f64)).round() as usize).min(max_shift);
        let search_lo = max_shift.saturating_sub(phys_max_shift);
        let search_hi = (max_shift + phys_max_shift).min(win_len.saturating_sub(1));
        let mut peak_idx = search_lo;
        let mut peak_val = f64::NEG_INFINITY;
        for (i, &val) in cc[search_lo..=search_hi].iter().enumerate() {
            if val > peak_val {
                peak_val = val;
                peak_idx = search_lo + i;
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

    #[inline]
    fn hw_shift_samples(&self) -> [f64; 3] {
        let s = -self.hw_offset_m3_s * (self.interp as f64) * (self.sample_rate as f64);
        [0.0, s, s]
    }

    /// Avalia a potência SRP-PHAT exata para um azimute `angle_deg`, retornando `(score, elev_deg)`.
    /// Em `ArrayMount::Vertical`, projeta no hemisfério frontal variando a elevação vertical (`-66°..+66°`).
    fn eval_srp_at_angle_with_elev(&self, angle_deg: f64) -> (f64, f64) {
        let scale = (self.interp as f64) * (self.sample_rate as f64);
        let hw_shift = self.hw_shift_samples();

        if self.mount == ArrayMount::Horizontal {
            let t = arrival_times_for_angle(angle_deg);
            let base_taus = [t[0] - t[1], t[0] - t[2], t[1] - t[2]];
            let mut best_shell = f64::NEG_INFINITY;
            for &(cos_el, shell_w) in &SRP_ELEV_SHELLS {
                let mut vals = [0.0_f64; 3];
                for p in 0..3 {
                    let pos = (self.max_shift as f64) + base_taus[p] * cos_el * scale + hw_shift[p];
                    vals[p] = sample_cc_pos(&self.cc_pairs[p], pos);
                }
                let val = score_srp_pairs(vals, shell_w);
                if val > best_shell {
                    best_shell = val;
                }
            }
            return (best_shell, 0.0);
        }

        let wrapped = wrap_angle_deg(angle_deg);
        let (az, back_atten) = if wrapped > 90.0 {
            let excess = wrapped - 90.0;
            (180.0 - wrapped, 0.30 * (-excess / 14.0).exp())
        } else if wrapped < -90.0 {
            let excess = -wrapped - 90.0;
            (-180.0 - wrapped, 0.30 * (-excess / 14.0).exp())
        } else {
            (wrapped, 1.0)
        };
        let ar = az.to_radians();
        let sin_az = ar.sin();

        let eval_3d = |elev_deg: f64| -> f64 {
            let er = elev_deg.to_radians();
            let s_right = er.cos() * sin_az;
            let s_top = er.sin();
            let t = arrival_times_for_pcb_vec(s_right, s_top);
            let taus = [t[0] - t[1], t[0] - t[2], t[1] - t[2]];
            let mut vals = [0.0_f64; 3];
            for p in 0..3 {
                let pos = (self.max_shift as f64) + taus[p] * scale + hw_shift[p];
                vals[p] = sample_cc_pos(&self.cc_pairs[p], pos);
            }
            let w = 1.0 - 0.005 * (elev_deg.abs() / 65.0);
            score_srp_pairs(vals, w)
        };

        let mut best_val = f64::NEG_INFINITY;
        let mut best_elev = 0.0_f64;
        for &elev_deg in &SRP_VERT_ELEVS_DEG {
            let v = eval_3d(elev_deg);
            if v > best_val {
                best_val = v;
                best_elev = elev_deg;
            }
        }
        // Refino fino da elevação ao redor da banda vencedora (±6° em passos de 2°)
        let coarse_el = best_elev;
        for step in -3..=3 {
            let cand_el = (coarse_el + (step as f64) * 2.0).clamp(-72.0, 72.0);
            let v = eval_3d(cand_el);
            if v > best_val {
                best_val = v;
                best_elev = cand_el;
            }
        }
        (best_val * back_atten, best_elev)
    }

    #[inline]
    fn eval_srp_at_angle(&self, angle_deg: f64) -> f64 {
        self.eval_srp_at_angle_with_elev(angle_deg).0
    }

    /// Interpola linearmente o mapa `srp_grid` (360°) em um ângulo arbitrário.
    fn interp_srp_grid(&self, angle_deg: f64) -> f64 {
        interp_grid_360(&self.srp_grid, angle_deg)
    }

    /// Varre os 360 graus via LUT SRP-PHAT, acumula temporalmente em sons contínuos para suprimir lóbulos espúrios
    /// e refina o pico global em sub-grau. Retorna `(angle_deg, confidence, contrast, polar, energy_db, elevation_deg)`.
    fn compute_srp_phat(&mut self, array_dbfs: f64) -> (f64, f64, f64, Vec<f32>, Vec<f32>, f64) {
        let mut inst_vals = [0.0_f64; SRP_GRID_SIZE];
        let mut inst_best_g = 0usize;
        let mut inst_best_val = f64::NEG_INFINITY;
        let hw_shift = self.hw_shift_samples();

        if self.mount == ArrayMount::Horizontal {
            for g in 0..SRP_GRID_SIZE {
                let mut max_shell = f64::NEG_INFINITY;
                for (s_idx, &(_, shell_w)) in SRP_ELEV_SHELLS.iter().enumerate() {
                    let entry = self.srp_lut_shells[s_idx][g];
                    let mut vals = [0.0_f64; 3];
                    for p in 0..3 {
                        let pos = (entry.idx0[p] as f64) + entry.frac[p] + hw_shift[p];
                        vals[p] = sample_cc_pos(&self.cc_pairs[p], pos);
                    }
                    let sv = score_srp_pairs(vals, shell_w);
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
        } else {
            // Placa vertical: varre o hemisfério frontal (-90°..+90°, g=90..=270) sobre as 13 elevações
            for vg in 0..SRP_VERT_AZ_LEN {
                let g = 90 + vg;
                let mut max_el = f64::NEG_INFINITY;
                for (e_idx, &elev_deg) in SRP_VERT_ELEVS_DEG.iter().enumerate() {
                    let entry = self.srp_lut_vertical[e_idx][vg];
                    let mut vals = [0.0_f64; 3];
                    for p in 0..3 {
                        let pos = (entry.idx0[p] as f64) + entry.frac[p] + hw_shift[p];
                        vals[p] = sample_cc_pos(&self.cc_pairs[p], pos);
                    }
                    let elev_w = 1.0 - 0.005 * (elev_deg.abs() / 65.0);
                    let sv = score_srp_pairs(vals, elev_w);
                    if sv > max_el {
                        max_el = sv;
                    }
                }
                inst_vals[g] = max_el;
                if max_el > inst_best_val {
                    inst_best_val = max_el;
                    inst_best_g = g;
                }
            }
            // Preenche o semiplano traseiro atenuado mantendo continuidade suave nas bordas ±90°
            for g in 0..90 {
                // -180°..-91° espelha -0°..-89° (g = 180 - g em termos de índice frontal 180 - g -> 91..180)
                let mirror_g = 180 - g;
                let excess = (90 - g) as f64;
                inst_vals[g] = inst_vals[mirror_g] * 0.30 * (-excess / 14.0).exp();
            }
            for g in 271..SRP_GRID_SIZE {
                // +91°..+179° espelha +89°..+1° (mirror_g = 540 - g => 269..181)
                let mirror_g = 540 - g;
                let excess = (g - 270) as f64;
                inst_vals[g] = inst_vals[mirror_g] * 0.30 * (-excess / 14.0).exp();
            }
        }
        self.inst_srp_grid = inst_vals;
        let gm = (inst_best_g + SRP_GRID_SIZE - 1) % SRP_GRID_SIZE;
        let gp = (inst_best_g + 1) % SRP_GRID_SIZE;
        let iden = inst_vals[gm] - 2.0 * inst_best_val + inst_vals[gp];
        let idelta = if iden.abs() > 1e-12 {
            (0.5 * (inst_vals[gm] - inst_vals[gp]) / iden).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        self.inst_angle_deg = wrap_angle_deg(-180.0 + (inst_best_g as f64) + idelta);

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

        let alpha_grid = if !self.srp_grid_valid || (self.last_onset && self.inactive_streak >= 8) {
            self.inst_flip_streak = 0;
            1.0
        } else if self.inst_flip_streak >= 2 {
            0.78
        } else if self.last_reverb_tail {
            0.08
        } else if self.last_onset {
            0.48
        } else if self.last_crest_ratio < 0.65 {
            0.16
        } else {
            0.28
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
            let cand_clamped = if self.mount == ArrayMount::Vertical {
                cand.clamp(-90.0, 90.0)
            } else {
                cand
            };
            let v = eval_combined(self, cand_clamped);
            if v > fine_best_val {
                fine_best_val = v;
                fine_best_deg = cand_clamped;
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
        let mut srp_angle_deg = wrap_angle_deg(fine_best_deg + delta_fine);
        if self.mount == ArrayMount::Vertical {
            srp_angle_deg = srp_angle_deg.clamp(-90.0, 90.0);
        }
        let (_, srp_elev_deg) = self.eval_srp_at_angle_with_elev(srp_angle_deg);

        // Calcula nível médio fora do lóbulo principal (> 25° do pico) para medir o contraste espacial
        let mut sidelobe_sum = 0.0_f64;
        let mut sidelobe_cnt = 0usize;
        let (g_start, g_end) = if self.mount == ArrayMount::Vertical {
            (90usize, 271usize)
        } else {
            (0usize, SRP_GRID_SIZE)
        };
        for g in g_start..g_end {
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

        (
            srp_angle_deg,
            srp_confidence,
            srp_contrast,
            polar,
            energy_db,
            srp_elev_deg,
        )
    }

    /// Atualiza o piso adaptativo de ruído RMS e retorna `(adaptive_thresh, onset_detected, is_reverb_tail, is_steady_rms)`.
    fn update_adaptive_vad(
        &mut self,
        max_rms: f64,
        min_rms_floor: f64,
    ) -> (f64, bool, bool, bool) {
        let floor_min = min_rms_floor.max(15.0);
        self.vad_frames_seen = self.vad_frames_seen.saturating_add(1);
        let mut is_steady_rms = false;
        let onset_detected;
        if !self.floor_init {
            self.noise_rms_floor = floor_min.min(max_rms.max(floor_min));
            self.fast_rms_env = max_rms.max(floor_min);
            self.prev_rms = max_rms;
            self.peak_decay_env = max_rms;
            self.steady_rms_streak = 0;
            self.rms_smooth_env = max_rms.max(floor_min);
            self.rms_win_min = self.rms_smooth_env;
            self.rms_win_max = self.rms_smooth_env;
            self.rms_win_prev_min = self.rms_smooth_env;
            self.rms_win_frames = 1;
            self.last_low_mod_noise = false;
            self.floor_init = true;
            onset_detected = false;
        } else {
            let rel_diff = (max_rms - self.prev_rms).abs() / self.prev_rms.max(1.0);
            let strict_steady = rel_diff < 0.006;
            is_steady_rms = rel_diff < 0.18;
            onset_detected =
                max_rms > self.fast_rms_env.max(self.noise_rms_floor).max(1.0) * 1.55;

            // Estatística mínima em janela móvel (~210 ms): distingue ruído contínuo ruidoso (baixa modulação)
            // de fala/eventos reais (alta modulação de envoltória)
            self.rms_smooth_env = 0.72 * self.rms_smooth_env + 0.28 * max_rms;
            if self.rms_smooth_env < self.rms_win_min {
                self.rms_win_min = self.rms_smooth_env;
            }
            if self.rms_smooth_env > self.rms_win_max {
                self.rms_win_max = self.rms_smooth_env;
            }
            self.rms_win_frames = self.rms_win_frames.saturating_add(1);
            let cur_mod = self.rms_win_max / self.rms_win_min.max(1.0);
            if self.rms_win_frames >= 28 {
                self.last_low_mod_noise = cur_mod < 1.48;
                self.rms_win_prev_min = self.rms_win_min;
                self.rms_win_min = self.rms_smooth_env;
                self.rms_win_max = self.rms_smooth_env;
                self.rms_win_frames = 0;
            } else if cur_mod >= 1.58 {
                self.last_low_mod_noise = false;
            }
            let low_mod_band = (self.last_low_mod_noise || (self.rms_win_frames >= 16 && cur_mod < 1.42))
                && !onset_detected
                && (!self.last_estimate.active || self.last_med_coh < 0.62);

            if strict_steady && !onset_detected {
                self.steady_rms_streak = self.steady_rms_streak.saturating_add(1);
            } else if rel_diff >= 0.14 || onset_detected {
                self.steady_rms_streak = 0;
            } else {
                self.steady_rms_streak = self.steady_rms_streak.saturating_sub(1);
            }

            let min_stat = self.rms_win_prev_min.min(self.rms_win_min).max(floor_min);
            let in_warmup = self.vad_frames_seen <= 24 && !self.last_estimate.active;
            let is_moving_target =
                self.last_estimate.active && self.particle_filter.innov_ema_deg.abs() >= 2.2;
            let stationary_machine = self.steady_rms_streak >= 14 && !is_moving_target;
            let (rate, target) = if max_rms < self.noise_rms_floor {
                (0.22, max_rms) // Queda rápida para acompanhar pausas silenciosas
            } else if in_warmup && !onset_detected && rel_diff < 0.22 {
                (0.18, max_rms) // Convergência inicial rápida ao ruído ambiente do galpão
            } else if stationary_machine {
                (0.10, max_rms) // Ruído tonal/estacionário plano
            } else if low_mod_band {
                (0.12, self.rms_smooth_env) // Ruído banda-larga ruidoso (fábrica/ventilador com jitter ±10%)
            } else if !self.last_estimate.active && rel_diff < 0.12 && !onset_detected {
                (0.05, self.rms_smooth_env) // Ajuste suave no repouso
            } else if !onset_detected && min_stat > self.noise_rms_floor * 1.15 && cur_mod < 2.2 {
                (0.018, min_stat) // Estatística mínima acompanha elevação gradual do fundo nos vales
            } else {
                (0.0005, max_rms) // Preserva o piso contra contaminação durante fala ou transientes
            };
            self.noise_rms_floor = (1.0 - rate) * self.noise_rms_floor + rate * target;
        }

        let adaptive_thresh = (self.noise_rms_floor * 1.35).max(min_rms_floor);
        let is_reverb_tail =
            !onset_detected && max_rms < self.peak_decay_env * 0.72 && max_rms <= self.prev_rms * 0.985;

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

        (
            adaptive_thresh,
            onset_detected,
            is_reverb_tail,
            is_steady_rms,
        )
    }

    #[inline]
    fn taus_to_wave_vec(&self, taus: [f64; 3]) -> [f64; 2] {
        let b = [
            SOUND_SPEED * taus[0],
            SOUND_SPEED * taus[1],
            SOUND_SPEED * taus[2],
        ];
        [
            self.pinv[0][0] * b[0] + self.pinv[0][1] * b[1] + self.pinv[0][2] * b[2],
            self.pinv[1][0] * b[0] + self.pinv[1][1] * b[1] + self.pinv[1][2] * b[2],
        ]
    }

    /// Estima e compensa automaticamente viés sistemático de latência no canal `M3` (`I2S1` vs `I2S0`)
    /// usando setores angulares ativos e a restrição física do manifold da velocidade do som (`||u|| <= 1`).
    fn update_hw_offset(&mut self, raw_taus: [f64; 3]) {
        let u_raw = self.taus_to_wave_vec(raw_taus);
        let u_cur = [
            u_raw[0] + self.hw_offset_m3_s * self.k3_vec[0],
            u_raw[1] + self.hw_offset_m3_s * self.k3_vec[1],
        ];
        let az = (-u_cur[0]).atan2(u_cur[1]).to_degrees();
        let sec = (((az + 180.0) / 30.0).floor().rem_euclid(HW_SECTORS as f64)) as usize;

        let cnt = self.hw_sector_counts[sec];
        if cnt == 0 {
            self.hw_sector_taus[sec] = raw_taus;
            self.hw_sector_counts[sec] = 1;
        } else {
            let new_cnt = cnt.saturating_add(1);
            let a = (1.0 / (new_cnt.min(24) as f64)).max(0.06);
            for p in 0..3 {
                self.hw_sector_taus[sec][p] += a * (raw_taus[p] - self.hw_sector_taus[sec][p]);
            }
            self.hw_sector_counts[sec] = new_cnt;
        }

        let mut active_u = [[0.0_f64; 2]; HW_SECTORS];
        let mut m = 0usize;
        let mut max_u_norm = 0.0_f64;
        let mut total_obs = 0u32;

        for s in 0..HW_SECTORS {
            let c = self.hw_sector_counts[s];
            if c < 2 {
                continue;
            }
            total_obs = total_obs.saturating_add(c);
            let u = self.taus_to_wave_vec(self.hw_sector_taus[s]);
            let un = u[0].hypot(u[1]);
            if un > max_u_norm {
                max_u_norm = un;
            }
            active_u[m] = u;
            m += 1;
        }

        // Só compensa se houver acúmulo consistente e ao menos um setor violar o disco físico ||u|| <= 1,
        // evitando confundir fontes elevadas (cos(el) < 1) com atraso de hardware.
        if total_obs < 4 || m == 0 || max_u_norm <= 1.015 {
            return;
        }

        let eval_cost = |delta: f64| -> f64 {
            let mut overshoot = 0.0_f64;
            for &u in &active_u[..m] {
                let ux = u[0] + delta * self.k3_vec[0];
                let uy = u[1] + delta * self.k3_vec[1];
                let r = ux.hypot(uy);
                if r > 1.002 {
                    overshoot += (r - 1.002).powi(2);
                }
            }
            let reg = (delta / 40.0e-6).powi(2);
            30.0 * (overshoot / (m as f64)) + 0.002 * reg
        };

        const STEPS: usize = 129;
        let step = (2.0 * HW_OFFSET_MAX_S) / ((STEPS - 1) as f64);
        let mut best_d = 0.0_f64;
        let mut best_c = f64::INFINITY;
        for i in 0..STEPS {
            let d = -HW_OFFSET_MAX_S + (i as f64) * step;
            let c = eval_cost(d);
            if c < best_c {
                best_c = c;
                best_d = d;
            }
        }

        self.hw_offset_m3_s =
            (self.hw_offset_m3_s + 0.25 * (best_d - self.hw_offset_m3_s))
                .clamp(-HW_OFFSET_MAX_S, HW_OFFSET_MAX_S);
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

        let (adaptive_thresh, onset_detected, is_reverb_tail, is_steady_rms) =
            self.update_adaptive_vad(max_rms, vad_rms_thresh);
        self.last_onset = onset_detected;
        self.last_reverb_tail = is_reverb_tail;

        if max_rms < vad_rms_thresh {
            self.csd_valid = false;
            let mut est = self.last_estimate.clone();
            est.algorithm = algorithm;
            est.adaptive_floor_rms = self.noise_rms_floor;
            est.onset_detected = false;
            est.noise_weighted = noise_bins.is_some() || self.auto_noise_init;
            est.active = false;
            est.confidence *= 0.9;
            self.conf_ema = est.confidence;
            self.inactive_streak = self.inactive_streak.saturating_add(1);
            for v in &mut est.srp_polar {
                *v *= 0.85;
            }
            est.srp_energy_db = vec![array_dbfs as f32; SRP_POLAR_BINS];
            self.last_estimate = est.clone();
            return est;
        }

        let inputs = [s1, s2, s3];
        self.compute_welch_csd(inputs, means, onset_detected);

        self.update_auto_noise_floor(
            max_rms,
            adaptive_thresh,
            onset_detected,
            is_reverb_tail,
            is_steady_rms,
        );
        let alpha_csd = if !self.csd_valid || (!self.last_estimate.active && onset_detected) {
            1.0
        } else if is_reverb_tail {
            MSC_ALPHA_REVERB
        } else {
            MSC_ALPHA_STEADY
        };
        self.update_csd_and_msc(alpha_csd);

        let (noise_weighted, high_snr_bins) = self.update_bin_weights(noise_bins);
        let vad_triggered =
            (max_rms >= adaptive_thresh) || (noise_weighted && high_snr_bins >= 4);

        let (t12_raw, coh12) = self.gcc_phat_pair(0);
        let (t13_raw, coh13) = self.gcc_phat_pair(1);
        let (t23_raw, coh23) = self.gcc_phat_pair(2);

        let closure_err_us = (t12_raw + t23_raw - t13_raw).abs() * 1e6;
        let min_coh = coh12.min(coh13).min(coh23);
        let mut coh_sorted = [coh12, coh13, coh23];
        coh_sorted.sort_by(|a, b| a.total_cmp(b));
        let med_coh = coh_sorted[1];
        self.last_med_coh = med_coh;
        if vad_triggered && !is_reverb_tail && min_coh >= 0.42 && closure_err_us <= 45.0 {
            self.update_hw_offset([t12_raw, t13_raw, t23_raw]);
        }

        let t12 = t12_raw;
        let t13 = t13_raw + self.hw_offset_m3_s;
        let t23 = t23_raw + self.hw_offset_m3_s;

        let coh_score = ((min_coh - 0.22) / 0.55).clamp(0.0, 1.0);
        let closure_score = (1.0 - (closure_err_us / 95.0)).clamp(0.0, 1.0);
        let linear_confidence = (coh_score * closure_score).clamp(0.0, 1.0);

        let [ux, uy] = self.taus_to_wave_vec([t12, t13, t23]);
        let (linear_angle_deg, linear_elev_deg) = if self.mount == ArrayMount::Vertical {
            let s_right = -ux;
            let s_top = uy;
            let r_sq = s_right * s_right + s_top * s_top;
            let (sr, st) = if r_sq > 0.99 {
                let scale = 0.995 / r_sq.sqrt();
                (s_right * scale, s_top * scale)
            } else {
                (s_right, s_top)
            };
            let s_fwd = (1.0 - sr * sr - st * st).max(0.0).sqrt();
            let az = if sr.is_finite()
                && st.is_finite()
                && (sr.abs() > 1e-9 || s_fwd > 1e-9)
            {
                sr.atan2(s_fwd).to_degrees()
            } else {
                self.last_estimate.raw_angle_deg
            };
            let el = st.clamp(-1.0, 1.0).asin().to_degrees();
            (az, if el.is_finite() { el } else { 0.0 })
        } else {
            let dx = -ux;
            let dy = uy;
            let az = if dx.is_finite() && dy.is_finite() && (dx.abs() > 1e-9 || dy.abs() > 1e-9) {
                dx.atan2(dy).to_degrees()
            } else {
                self.last_estimate.raw_angle_deg
            };
            (az, 0.0)
        };

        let (srp_angle_deg, srp_confidence, srp_contrast, srp_polar, srp_energy_db, srp_elev_deg) =
            self.compute_srp_phat(array_dbfs);

        // Mesmo quando o ruído estacionário não dispara o gatilho de detecção de evento,
        // mantém o mapa de calor acústico (dBFS) atualizado para visualização do ruído contínuo.
        if !vad_triggered {
            let mut est = self.last_estimate.clone();
            est.algorithm = algorithm;
            est.mount = self.mount;
            est.sector_180 = self.sector_180;
            est.adaptive_floor_rms = self.noise_rms_floor;
            est.onset_detected = false;
            est.noise_weighted = noise_weighted;
            est.active = false;
            est.confidence *= 0.9;
            self.conf_ema = est.confidence;
            self.inactive_streak = self.inactive_streak.saturating_add(1);
            est.srp_contrast = srp_contrast;
            for v in &mut est.srp_polar {
                *v *= 0.85;
            }
            est.srp_energy_db = srp_energy_db;
            self.last_estimate = est.clone();
            return est;
        }

        let (raw_angle_deg, base_confidence, elevation_deg) = match algorithm {
            DoaAlgorithm::SrpPhat => (srp_angle_deg, srp_confidence, srp_elev_deg),
            DoaAlgorithm::GccPhatLinear => (linear_angle_deg, linear_confidence, linear_elev_deg),
        };
        // Penaliza frames onde os pares apresentam inconsistência de fechamento, baixa coerência mediana
        // ou baixa razão sinal/ruído frente ao piso do ambiente (rejeita disparos falsos em ambientes ruidosos)
        let closure_penalty = if closure_err_us > 65.0 {
            (1.0 - ((closure_err_us - 65.0) / 140.0)).clamp(0.30, 1.0)
        } else {
            1.0
        };
        let coh_gate = if med_coh < 0.34 {
            (med_coh / 0.34).clamp(0.18, 1.0).powi(2)
        } else {
            1.0
        };
        let snr_ratio = max_rms / self.noise_rms_floor.max(1.0);
        let snr_gate = if noise_weighted && high_snr_bins >= 6 {
            1.0
        } else {
            ((snr_ratio - 1.05) / 0.60).clamp(0.45, 1.0)
        };
        let inst_confidence =
            (base_confidence * closure_penalty * coh_gate * snr_gate).clamp(0.0, 1.0);
        // Suavização assimétrica da confiança para eliminar oscilações entre sílabas e consoantes
        let confidence = if !self.conf_init || (!self.last_estimate.active && onset_detected) {
            self.conf_ema = inst_confidence;
            self.conf_init = true;
            inst_confidence
        } else {
            let a_conf = if inst_confidence >= self.conf_ema { 0.45 } else { 0.22 };
            self.conf_ema = (1.0 - a_conf) * self.conf_ema + a_conf * inst_confidence;
            self.conf_ema
        };

        // Histerese Schmitt para evitar pisca-pisca de ativo/inativo em rajadas ruidosas
        // Quando o nó opera em setor 180°, sons vindos pelas costas (|raw| > 90..95°) são descartados
        let sector_180_limit = if self.last_estimate.active { 95.0 } else { 90.0 };
        let outside_sector_180 =
            self.sector_180 && self.mount == ArrayMount::Horizontal && raw_angle_deg.abs() > sector_180_limit;
        let active_gate = if self.last_estimate.active { 0.22 } else { 0.29 };
        if confidence < active_gate || outside_sector_180 {
            let mut est = self.last_estimate.clone();
            est.algorithm = algorithm;
            est.mount = self.mount;
            est.sector_180 = self.sector_180;
            est.raw_angle_deg = raw_angle_deg;
            est.elevation_deg = elevation_deg;
            est.t12_us = t12 * 1e6;
            est.t13_us = t13 * 1e6;
            est.t23_us = t23 * 1e6;
            est.closure_err_us = closure_err_us;
            est.confidence = if outside_sector_180 {
                (confidence * 0.35).min(0.18)
            } else {
                confidence
            };
            est.srp_contrast = srp_contrast;
            est.srp_polar = srp_polar;
            est.srp_energy_db = srp_energy_db;
            est.adaptive_floor_rms = self.noise_rms_floor;
            est.onset_detected = false;
            est.noise_weighted = noise_weighted;
            est.active = false;
            self.conf_ema = est.confidence;
            self.inactive_streak = self.inactive_streak.saturating_add(1);
            self.last_estimate = est.clone();
            return est;
        }

        // Rastreamento direcional bayesiano em S^1 via Filtro de Partículas Circular
        // acoplado diretamente ao mapa espacial 360° (com Precedência/Haas em caudas e ataques).
        let mut clamped_srp_grid = self.inst_srp_grid;
        let front_only = self.sector_180 || self.mount == ArrayMount::Vertical;
        if self.sector_180 && self.mount == ArrayMount::Horizontal {
            // Atenua região traseira para evitar que partículas exploratórias puxem o feixe de 180° para trás
            for (g, v) in clamped_srp_grid.iter_mut().enumerate() {
                if g < 85 || g > 275 {
                    *v *= 0.20;
                }
            }
        }
        let (likelihood_grid, pf_peak_deg) = match algorithm {
            DoaAlgorithm::SrpPhat => (Some(&clamped_srp_grid), if front_only { self.inst_angle_deg.clamp(-95.0, 95.0) } else { self.inst_angle_deg }),
            DoaAlgorithm::GccPhatLinear => (None, if front_only { raw_angle_deg.clamp(-95.0, 95.0) } else { raw_angle_deg }),
        };
        let allow_turn_reset = self.inactive_streak >= 22;
        self.inactive_streak = 0;
        let mut angle_deg = self.particle_filter.step(
            likelihood_grid,
            pf_peak_deg,
            confidence,
            self.last_crest_ratio,
            onset_detected,
            allow_turn_reset,
            is_reverb_tail,
        );
        if front_only {
            let cap = if self.mount == ArrayMount::Vertical { 90.0 } else { 95.0 };
            angle_deg = wrap_angle_deg(angle_deg).clamp(-cap, cap);
        }
        let est = TdoaEstimate {
            algorithm,
            mount: self.mount,
            sector_180: self.sector_180,
            angle_deg,
            raw_angle_deg,
            elevation_deg,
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

        let (srp_ang, srp_conf, srp_contrast, polar, _energy_db, _elev_deg) =
            engine.compute_srp_phat(-20.0);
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

    #[test]
    fn test_msc_srp_phat_suppresses_incoherent_noise_and_stabilizes_doa() {
        let sr = 32_000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();
        let target_deg = 35.0_f64;

        let mut seed = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next_u01 = || -> f64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 16) as u32 as f64) / (u32::MAX as f64)
        };

        let mut est = TdoaEstimate::default();
        for frame in 0..14 {
            let mut sigs = directional_signal(target_deg, sr, len, |t| {
                let phase_shift = (frame as f64) * 0.37;
                750.0 * (2.0 * PI * 760.0 * t + phase_shift).sin()
                    + 620.0 * (2.0 * PI * 1340.0 * t + 1.3 * phase_shift).sin()
                    + 420.0 * (2.0 * PI * 2020.0 * t + 0.7 * phase_shift).cos()
            });

            // Injeta ruído espacialmente incoerente intenso em 2400..3500 Hz com fase aleatória por canal e quadro
            let rand_freqs = [2450.0_f64, 2780.0, 3120.0, 3410.0];
            for c in 0..3 {
                let phases: Vec<f64> = rand_freqs.iter().map(|_| next_u01() * 2.0 * PI).collect();
                for i in 0..len {
                    let t = (i as f64) / (sr as f64);
                    let mut n_incoh = 0.0_f64;
                    for (idx, &freq) in rand_freqs.iter().enumerate() {
                        n_incoh += 1150.0 * (2.0 * PI * freq * t + phases[idx]).sin();
                    }
                    // Componente branca descorrelacionada adicional
                    n_incoh += (next_u01() * 2.0 - 1.0) * 320.0;
                    sigs[c][i] += n_incoh as f32;
                }
            }

            est = engine.process_with_options(
                &sigs[0],
                &sigs[1],
                &sigs[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
        }

        let bin_coherent = ((760.0 * (engine.n_fft as f64)) / (sr as f64)).round() as usize;
        let msc_coherent = (engine.msc_pairs[0][bin_coherent]
            + engine.msc_pairs[1][bin_coherent]
            + engine.msc_pairs[2][bin_coherent])
            / 3.0;

        let bin_lo = ((2400.0 * (engine.n_fft as f64)) / (sr as f64)).round() as usize;
        let bin_hi = ((3500.0 * (engine.n_fft as f64)) / (sr as f64)).round() as usize;
        let mut incoh_sum = 0.0_f64;
        let mut incoh_cnt = 0usize;
        for b in bin_lo..=bin_hi {
            for p in 0..3 {
                incoh_sum += engine.msc_pairs[p][b];
                incoh_cnt += 1;
            }
        }
        let msc_incoherent = incoh_sum / (incoh_cnt.max(1) as f64);

        assert!(
            msc_coherent > 0.85,
            "Coerência MSC na banda direcional (760 Hz) deveria permanecer alta (>0.85), obteve {:.3}",
            msc_coherent
        );
        assert!(
            msc_incoherent < 0.65 && msc_coherent - msc_incoherent > 0.25,
            "MSC deveria atenuar banda incoerente (coh={:.3}, incoh={:.3})",
            msc_coherent,
            msc_incoherent
        );
        assert!(est.active);
        let err = angular_diff(est.raw_angle_deg, target_deg);
        assert!(
            err < 6.0,
            "MSC-SRP-PHAT + PHAT-β deveria localizar +35° sob interferência incoerente intensa (obteve {:.2}°, erro={:.2}°)",
            est.raw_angle_deg,
            err
        );
    }

    #[test]
    fn test_auto_noise_floor_learns_per_node_without_manual_capture() {
        let sr = 32_000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();

        // 1. Quadros estacionários em repouso com máquina em -110° (580 Hz) e SEM perfil manual (noise_bins = None)
        let mut last_idle = TdoaEstimate::default();
        for _ in 0..36 {
            let machine_idle = directional_signal(-110.0, sr, len, |t| {
                1800.0 * (2.0 * PI * 580.0 * t).sin()
            });
            last_idle = engine.process_with_options(
                &machine_idle[0],
                &machine_idle[1],
                &machine_idle[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
        }
        assert!(!last_idle.active);
        assert!(
            engine.auto_noise_init && last_idle.noise_weighted,
            "Motor deveria aprender piso espectral automático por nó sem captura manual"
        );

        // 2. Surge voz mais fraca a +45° (1120/1820 Hz) enquanto a máquina continua no mesmo nível em -110°
        let machine = directional_signal(-110.0, sr, len, |t| {
            1800.0 * (2.0 * PI * 580.0 * t).sin()
        });
        let voice = directional_signal(45.0, sr, len, |t| {
            480.0 * (2.0 * PI * 1120.0 * t).sin() + 360.0 * (2.0 * PI * 1820.0 * t).cos()
        });
        let mut mix = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
        for c in 0..3 {
            for i in 0..len {
                mix[c][i] = machine[c][i] + voice[c][i];
            }
        }

        let mut est = TdoaEstimate::default();
        for _ in 0..3 {
            est = engine.process_with_options(
                &mix[0],
                &mix[1],
                &mix[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
        }

        let bin_machine = ((580.0 * (engine.n_fft as f64)) / (sr as f64)).round() as usize;
        assert!(
            engine.bin_weights[bin_machine] < 0.35,
            "Bin da máquina (580 Hz) deveria ser atenuado pelo piso espectral automático (w={:.3})",
            engine.bin_weights[bin_machine]
        );
        assert!(est.active && est.noise_weighted);
        let err = angular_diff(est.raw_angle_deg, 45.0);
        assert!(
            err < 10.0,
            "Piso automático por nó deveria ignorar máquina estacionária (-110°) e localizar fala mais fraca a +45° (obteve {:.2}°)",
            est.raw_angle_deg
        );
    }

    #[test]
    fn test_circular_particle_filter_tracks_moving_source_smoothly() {
        let sr = 32_000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();

        let mut max_err = 0.0_f64;
        for step in 0..24 {
            let target_deg = -60.0 + (step as f64) * 5.5;
            let sigs = directional_signal(target_deg, sr, len, |t| {
                let p = (step as f64) * 0.45;
                850.0 * (2.0 * PI * 680.0 * t + p).sin()
                    + 640.0 * (2.0 * PI * 1350.0 * t + 0.8 * p).cos()
                    + 420.0 * (2.0 * PI * 2150.0 * t).sin()
            });
            let est = engine.process_with_options(
                &sigs[0],
                &sigs[1],
                &sigs[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
            assert!(est.active);
            if step >= 2 {
                let err = angular_diff(est.angle_deg, target_deg);
                if err > max_err {
                    max_err = err;
                }
            }
        }
        assert!(
            max_err < 10.0,
            "Filtro de partículas circular deveria rastrear trajetória contínua com baixo atraso (max_err={:.2}°)",
            max_err
        );
    }

    #[test]
    fn test_circular_particle_filter_rejects_brief_glitch_without_drifting() {
        let sr = 32_000;
        let mut engine = TdoaEngine::new(sr);
        let len = engine.window_len();

        let synth = |az: f64, frame: usize| {
            directional_signal(az, sr, len, |t| {
                let p = (frame as f64) * 0.31;
                900.0 * (2.0 * PI * 720.0 * t + p).sin()
                    + 700.0 * (2.0 * PI * 1420.0 * t + 0.5).cos()
                    + 450.0 * (2.0 * PI * 2240.0 * t).sin()
            })
        };

        let mut worst_err = 0.0_f64;
        for frame in 0..10 {
            // Quadro 5 simula um reflexo/interferência espúria isolada em -115° com mesma amplitude (sem onset)
            let az = if frame == 5 { -115.0 } else { 20.0 };
            let sigs = synth(az, frame);
            let est = engine.process_with_options(
                &sigs[0],
                &sigs[1],
                &sigs[2],
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
            assert!(est.active);
            if frame >= 2 {
                let err = angular_diff(est.angle_deg, 20.0);
                if err > worst_err {
                    worst_err = err;
                }
            }
        }
        assert!(
            worst_err < 8.0,
            "Filtro de partículas circular deveria rejeitar glitch isolado em -115° mantendo direção em +20° (worst_err={:.2}°)",
            worst_err
        );
    }

    #[test]
    fn test_reverberant_speech_consistency_and_turn_switching() {
        let sr = 32_000_usize;
        let hop = 240_usize;
        let win = 1024_usize;
        let n_frames = 220usize;
        let total_samples = n_frames * hop + win + 4096;

        let mut dry = vec![0.0_f64; total_samples];
        let mut s_rng = 0xCAFE_BABE_1234_5678_u64;
        let mut rand_s = || -> f64 {
            s_rng = s_rng
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (((s_rng >> 16) as u32 as f64) / (u32::MAX as f64)) * 2.0 - 1.0
        };
        for (n, dst) in dry.iter_mut().enumerate() {
            let t = (n as f64) / (sr as f64);
            // 0.35s iniciais de ruído ambiente puro seguidos por duas falas separadas por pausa
            if t < 0.35 {
                continue;
            }
            let lt = t - 0.35;
            if lt % 0.85 < 0.58 {
                let am = 0.35 + 0.65 * (2.0 * PI * 3.6 * lt).sin().powi(2);
                let f0 = 160.0 + 26.0 * (1.8 * lt).sin();
                let mut v = 0.0;
                for h in 1..=10 {
                    let fh = f0 * (h as f64);
                    let env_h = 1.0 / (1.0 + ((fh - 550.0) / 420.0).powi(2))
                        + 0.7 / (1.0 + ((fh - 1650.0) / 480.0).powi(2));
                    v += env_h * (2.0 * PI * fh * lt + (h as f64) * 0.3).sin();
                }
                *dst = am * (0.28 * v + 0.25 * rand_s());
            }
        }

        // Reflexões de sala realistas (12 raios de 6ms a 60ms, DRR ≈ +2 dB)
        let mut taps = vec![(0.0_f64, 0usize, 1.0_f64)];
        for r in 1..=12 {
            let az = -170.0 + ((r * 137) % 340) as f64;
            let delay_ms = 6.0 + (r as f64) * 4.5;
            let d_samp = ((delay_ms / 1000.0) * (sr as f64)) as usize;
            let gain = 0.32 * (-delay_ms / 45.0).exp() * if r % 2 == 0 { 1.0 } else { -1.0 };
            taps.push((az, d_samp, gain));
        }

        let target_az = -42.0_f64;
        let mut m = [
            vec![0.0_f64; total_samples],
            vec![0.0_f64; total_samples],
            vec![0.0_f64; total_samples],
        ];
        let mic_gains = [0.68_f64, 1.08, 0.98];
        for (k_idx, &(tap_az, d_samp, gain)) in taps.iter().enumerate() {
            let az = if k_idx == 0 { target_az } else { wrap_angle_deg(tap_az) };
            let g = 1850.0 * gain;
            let taus = arrival_times_for_angle(az);
            for c in 0..3 {
                let tot = d_samp as f64 + taus[c] * (sr as f64);
                let i0 = tot.floor() as isize;
                let frac = tot - (i0 as f64);
                for n in (d_samp + 20)..total_samples {
                    let idx = (n as isize) - i0;
                    if idx >= 1 && (idx as usize) < total_samples {
                        let s = dry[idx as usize] * (1.0 - frac) + dry[(idx - 1) as usize] * frac;
                        m[c][n] += g * s * mic_gains[c];
                    }
                }
            }
        }
        for n in 0..total_samples {
            for c in 0..3 {
                m[c][n] += rand_s() * 260.0 * mic_gains[c];
            }
        }

        let mut engine = TdoaEngine::new(sr as u32);
        let mut act_errs = Vec::new();
        let mut raw_errs = Vec::new();
        let mut jumps = Vec::new();
        let mut prev_ang: Option<f64> = None;
        for f in 0..n_frames {
            let off = f * hop;
            let s0: Vec<f32> = m[0][off..off + win].iter().map(|&v| v as f32).collect();
            let s1: Vec<f32> = m[1][off..off + win].iter().map(|&v| v as f32).collect();
            let s2: Vec<f32> = m[2][off..off + win].iter().map(|&v| v as f32).collect();
            let est = engine.process_with_options(&s0, &s1, &s2, sr as u32, 22.0, DoaAlgorithm::SrpPhat, None);
            if f >= 46 && est.active {
                act_errs.push(angular_diff(est.angle_deg, target_az));
                raw_errs.push(angular_diff(est.raw_angle_deg, target_az));
                if let Some(pa) = prev_ang {
                    jumps.push(angular_diff(est.angle_deg, pa));
                }
                prev_ang = Some(est.angle_deg);
            } else if f >= 46 {
                prev_ang = None;
            }
        }

        let n = act_errs.len().max(1) as f64;
        let mean_err = act_errs.iter().sum::<f64>() / n;
        let mean_raw = raw_errs.iter().sum::<f64>() / n;
        let mean_jump = if jumps.is_empty() {
            0.0
        } else {
            jumps.iter().sum::<f64>() / (jumps.len() as f64)
        };
        assert!(
            engine.auto_noise_init && engine.noise_rms_floor < 380.0,
            "VAD/piso não deveria ser contaminado pela fala (floor={:.1})",
            engine.noise_rms_floor
        );
        assert!(
            act_errs.len() >= 100 && mean_err < 5.0 && mean_jump < 1.2,
            "Fala reverberante com pausas deveria manter baixo erro/jitter (act={}, mean_err={:.2}°, raw={:.2}°, mean_jump={:.2}°, floor={:.1}, nw={})",
            act_errs.len(),
            mean_err,
            mean_raw,
            mean_jump,
            engine.noise_rms_floor,
            engine.auto_noise_init
        );

        // Troca de interlocutor após pausa de 240ms (-42° -> +120°) deve travar em <= 4 quadros ativos
        let mut turn_engine = TdoaEngine::new(sr as u32);
        for f in 0..10 {
            let s = directional_signal(-42.0, sr as u32, win, |t| {
                let p = (f as f64) * 0.25;
                800.0 * (2.0 * PI * 620.0 * t + p).sin() + 650.0 * (2.0 * PI * 1450.0 * t).cos()
            });
            let est = turn_engine.process_with_options(&s[0], &s[1], &s[2], sr as u32, 22.0, DoaAlgorithm::SrpPhat, None);
            assert!(est.active);
        }
        let quiet = vec![0.0_f32; win];
        for _ in 0..30 {
            let _ = turn_engine.process_with_options(&quiet, &quiet, &quiet, sr as u32, 22.0, DoaAlgorithm::SrpPhat, None);
        }
        let mut locked_within_4 = false;
        for f in 0..6 {
            let s = directional_signal(120.0, sr as u32, win, |t| {
                let p = (f as f64) * 0.25;
                800.0 * (2.0 * PI * 680.0 * t + p).sin() + 650.0 * (2.0 * PI * 1650.0 * t).cos()
            });
            let est = turn_engine.process_with_options(&s[0], &s[1], &s[2], sr as u32, 22.0, DoaAlgorithm::SrpPhat, None);
            if f < 4 && est.active && angular_diff(est.angle_deg, 120.0) < 8.0 {
                locked_within_4 = true;
            }
        }
        assert!(locked_within_4, "Troca de interlocutor pós-pausa deveria travar em <= 4 quadros");
    }

    #[test]
    fn test_etapa1_geometric_pair_fusion_suppresses_single_pair_sidelobe() {
        let unanimous = score_srp_pairs([0.80, 0.80, 0.80], 1.0);
        let two_of_three = score_srp_pairs([0.85, 0.85, 0.0], 1.0);
        let single_spike = score_srp_pairs([0.95, 0.0, 0.0], 1.0);
        let sidelobe = score_srp_pairs([0.38, 0.0, 0.0], 1.0);

        assert!(
            (unanimous - 0.80).abs() < 1e-6,
            "Consenso unânime deve preservar valor exacto ({:.4})",
            unanimous
        );
        assert!(
            two_of_three > 0.38,
            "Consenso 2-de-3 deve permanecer robusto se 1 par sofrer nulificação ({:.4})",
            two_of_three
        );
        assert!(
            single_spike < 0.13 && single_spike < 0.30 * two_of_three && sidelobe < 0.06,
            "Lóbulo fantasma em 1 único par deve ser severamente suprimido (spike={:.4}, lobe={:.4})",
            single_spike,
            sidelobe
        );
    }

    #[test]
    fn test_etapa1_welch_intra_block_msc_first_frame_and_contrast() {
        let sr = 32000u32;
        let mut speech_eng = TdoaEngine::new(sr);
        let mut noise_eng = TdoaEngine::new(sr);
        let win = speech_eng.window_len();

        // Frame 0 isolado (sem histórico prévio): fala harmônica banda larga a +42°
        let speech = directional_signal(42.0, sr, win, |t| {
            950.0 * (2.0 * PI * 480.0 * t).sin()
                + 850.0 * (2.0 * PI * 910.0 * t + 0.4).sin()
                + 700.0 * (2.0 * PI * 1420.0 * t + 1.1).sin()
                + 550.0 * (2.0 * PI * 2050.0 * t + 0.7).sin()
        });
        let est_speech = speech_eng.process_with_options(
            &speech[0],
            &speech[1],
            &speech[2],
            sr,
            20.0,
            DoaAlgorithm::SrpPhat,
            None,
        );
        assert!(
            est_speech.active && angular_diff(est_speech.angle_deg, 42.0) < 4.5,
            "Welch intra-bloco deve localizar com precisão já no 1º quadro (angle={:.2}°)",
            est_speech.angle_deg
        );
        assert!(
            est_speech.srp_contrast > 0.55,
            "Fusão geométrica + Welch deve entregar alto contraste SRP ({:.3})",
            est_speech.srp_contrast
        );

        // Frame 0 isolado de ruído descorrelacionado nos 3 canais (sem sub-janelas, MSC seria trivialmente 1.0)
        let mut uncorr = [vec![0.0_f32; win], vec![0.0_f32; win], vec![0.0_f32; win]];
        for (c, buf) in uncorr.iter_mut().enumerate() {
            let mut state = 0x9E37_79B9_7F4A_7C15_u64
                ^ (c as u64 + 1).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            for slot in buf.iter_mut() {
                state = state.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                let u = (((state >> 32) as u32) as f64 / (u32::MAX as f64)) * 2.0 - 1.0;
                *slot = (u * 1100.0) as f32;
            }
        }
        let est_noise = noise_eng.process_with_options(
            &uncorr[0],
            &uncorr[1],
            &uncorr[2],
            sr,
            20.0,
            DoaAlgorithm::SrpPhat,
            None,
        );
        assert!(
            est_noise.confidence + 0.15 < est_speech.confidence
                && est_noise.srp_contrast < est_speech.srp_contrast,
            "MSC Welch intra-bloco deve rejeitar ruído incoerente já no 1º quadro (noise_conf={:.3}, speech_conf={:.3})",
            est_noise.confidence,
            est_speech.confidence
        );
    }

    #[test]
    fn test_etapa1_auto_hw_offset_m3_compensation() {
        let sr = 32000u32;
        let mut engine = TdoaEngine::new(sr);
        let win = engine.window_len();
        let hw_lag_s = 1.0 / (sr as f64); // +31.25 µs (1 amostra de atraso de M3 no I2S1)

        let synth_skewed = |az: f64, frame: usize| {
            let dt = arrival_times_for_angle(az);
            let mut ch = [vec![0.0_f32; win], vec![0.0_f32; win], vec![0.0_f32; win]];
            for c in 0..3 {
                let d = dt[c] + if c == 2 { hw_lag_s } else { 0.0 };
                for i in 0..win {
                    let t = (frame * 240 + i) as f64 / (sr as f64) - d;
                    let val = 950.0 * (2.0 * PI * 520.0 * t).sin()
                        + 820.0 * (2.0 * PI * 980.0 * t + 0.5).sin()
                        + 760.0 * (2.0 * PI * 1580.0 * t + 1.1).sin()
                        + 580.0 * (2.0 * PI * 2240.0 * t + 0.3).sin();
                    ch[c][i] = val as f32;
                }
            }
            ch
        };

        // Fala no hemisfério de -120°/180° (onde atraso em M3 viola sutilmente ||u|| <= 1)
        for f in 0..14 {
            let s = synth_skewed(-120.0, f);
            let _ = engine.process_with_options(
                &s[0],
                &s[1],
                &s[2],
                sr,
                20.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
        }

        let est_us = engine.hw_offset_m3_us();
        assert!(
            est_us >= 23.0 && est_us <= 38.0,
            "Auto-calibração de M3 deveria convergir próximo a +31.25 µs (obteve {:.2} µs)",
            est_us
        );

        // Avalia em 0° (onde +31.25 µs sem compensação deslocaria a DOA em ~5.3°)
        let mut est_front = TdoaEstimate::default();
        for f in 14..22 {
            let s = synth_skewed(0.0, f);
            est_front = engine.process_with_options(
                &s[0],
                &s[1],
                &s[2],
                sr,
                20.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
        }
        assert!(
            est_front.active && angular_diff(est_front.angle_deg, 0.0) < 2.0,
            "Com compensação de M3 ativa, erro em 0° deve ser < 2° (obteve {:.2}°, offset={:.2} µs)",
            est_front.angle_deg,
            engine.hw_offset_m3_us()
        );
    }

    #[test]
    fn test_noisy_environment_suppresses_loud_fluctuating_broadband_noise() {
        let sr = 32000u32;
        let mut engine = TdoaEngine::new(sr);
        let win = engine.window_len();

        let mut rng = 0xCAFE_BABE_1234_5678_u64;
        let mut next_gauss = || {
            let mut s = 0.0_f64;
            for _ in 0..12 {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s += ((rng >> 32) as u32) as f64 / (u32::MAX as f64);
            }
            s - 6.0
        };

        // 50 quadros (~375 ms) de ruído banda-larga intenso e flutuante (~1800 RMS) sem fonte direcional
        let mut false_active_after_warmup = 0usize;
        for f in 0..50 {
            let mod_amp = 1700.0 * (1.0 + 0.12 * (f as f64 * 0.45).sin());
            let ch0: Vec<f32> = (0..win).map(|_| (next_gauss() * mod_amp) as f32).collect();
            let ch1: Vec<f32> = (0..win).map(|_| (next_gauss() * mod_amp) as f32).collect();
            let ch2: Vec<f32> = (0..win).map(|_| (next_gauss() * mod_amp) as f32).collect();
            let est = engine.process_with_options(
                &ch0,
                &ch1,
                &ch2,
                sr,
                22.0,
                DoaAlgorithm::SrpPhat,
                None,
            );
            if f >= 32 && est.active {
                false_active_after_warmup += 1;
            }
        }
        assert_eq!(
            false_active_after_warmup, 0,
            "Ruído banda-larga alto flutuante não deve gerar raios falsos após adaptação"
        );
    }

    #[test]
    fn test_noisy_environment_low_snr_speech_stability() {
        let sr = 32000u32;
        let mut engine = TdoaEngine::new(sr);
        let win = engine.window_len();

        let mut rng = 0x1234_5678_9ABC_DEF0_u64;
        let mut next_gauss = || {
            let mut s = 0.0_f64;
            for _ in 0..12 {
                rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                s += ((rng >> 32) as u32) as f64 / (u32::MAX as f64);
            }
            s - 6.0
        };

        // Adapta em ruído difuso + zumbido forte (SNR baixa depois quando entrar voz a -55°)
        for _ in 0..32 {
            let ch0: Vec<f32> = (0..win).map(|_| (next_gauss() * 750.0) as f32).collect();
            let ch1: Vec<f32> = (0..win).map(|_| (next_gauss() * 750.0) as f32).collect();
            let ch2: Vec<f32> = (0..win).map(|_| (next_gauss() * 750.0) as f32).collect();
            let _ = engine.process_with_options(&ch0, &ch1, &ch2, sr, 22.0, DoaAlgorithm::SrpPhat, None);
        }

        // Voz direcional a -55° (~1150 RMS => SNR efetiva de apenas ~+3.7 dB sobre ruído de 750 RMS)
        let mut errs = Vec::new();
        for f in 0..18 {
            let voice = directional_signal(-55.0, sr, win, |t| {
                let p = (f as f64) * 0.25;
                820.0 * (2.0 * PI * 480.0 * t + p).sin()
                    + 760.0 * (2.0 * PI * 920.0 * t + 0.5).cos()
                    + 640.0 * (2.0 * PI * 1480.0 * t + 1.1).sin()
            });
            let n0: Vec<f32> = voice[0].iter().map(|&v| v + (next_gauss() * 750.0) as f32).collect();
            let n1: Vec<f32> = voice[1].iter().map(|&v| v + (next_gauss() * 750.0) as f32).collect();
            let n2: Vec<f32> = voice[2].iter().map(|&v| v + (next_gauss() * 750.0) as f32).collect();
            let est = engine.process_with_options(&n0, &n1, &n2, sr, 22.0, DoaAlgorithm::SrpPhat, None);
            if f >= 3 && est.active {
                errs.push(angular_diff(est.angle_deg, -55.0));
            }
        }
        assert!(errs.len() >= 10, "Voz em SNR +3.7 dB deveria permanecer detectada");
        let mean_err = errs.iter().sum::<f64>() / (errs.len() as f64);
        assert!(
            mean_err < 8.0,
            "Erro médio em ambiente ruidoso (+3.7 dB SNR) deveria ser < 8° (obteve {:.2}°)",
            mean_err
        );
    }

    fn vertical_3d_signal(az_deg: f64, elev_deg: f64, sr: u32, len: usize) -> [Vec<f32>; 3] {
        let er = elev_deg.to_radians();
        let ar = az_deg.to_radians();
        let s_right = er.cos() * ar.sin();
        let s_top = er.sin();
        let delays = arrival_times_for_pcb_vec(s_right, s_top);
        let mut out = [vec![0.0_f32; len], vec![0.0_f32; len], vec![0.0_f32; len]];
        let t0 = 0.012_f64;
        for c in 0..3 {
            for i in 0..len {
                let t = (i as f64) / (sr as f64) - delays[c] - t0;
                let env = (-0.5 * (t / 0.0024).powi(2)).exp();
                let wave = (2.0 * PI * 680.0 * t).sin()
                    + 0.7 * (2.0 * PI * 1490.0 * t).cos()
                    + 0.5 * (2.0 * PI * 2750.0 * t).sin();
                out[c][i] = (8000.0 * env * wave) as f32;
            }
        }
        out
    }

    #[test]
    fn test_vertical_mount_recovers_azimuth_across_different_heights() {
        let sr = 32000;
        let cases = [
            (0.0, -45.0),   // Fonte diretamente à frente, bem abaixo do nó
            (35.0, -50.0),  // Fonte +35° à direita e muito abaixo (-50° elevação)
            (-50.0, 42.0),  // Fonte -50° à esquerda e bem acima (+42° elevação)
            (18.0, 0.0),    // Fonte na mesma altura (anteriormente s_top≈0 falhava no plano 2D)
        ];

        for &algo in &[DoaAlgorithm::SrpPhat, DoaAlgorithm::GccPhatLinear] {
            for &(az_deg, elev_deg) in &cases {
                let mut engine = TdoaEngine::new(sr);
                engine.set_mount(ArrayMount::Vertical);
                let sigs = vertical_3d_signal(az_deg, elev_deg, sr, engine.window_len());
                let est = engine.process_with_options(
                    &sigs[0], &sigs[1], &sigs[2], sr, 30.0, algo, None,
                );
                assert!(
                    est.active,
                    "Placa vertical deveria detectar fonte 3D em az={}° elev={}° ({:?})",
                    az_deg, elev_deg, algo
                );
                let az_err = angular_diff(est.raw_angle_deg, az_deg);
                assert!(
                    az_err < 2.0,
                    "Azimute horizontal vertical-3D errado para az={}° elev={}° ({:?}): est={:.2}° (err={:.2}°)",
                    az_deg, elev_deg, algo, est.raw_angle_deg, az_err
                );
                assert!(
                    (est.elevation_deg - elev_deg).abs() < 6.0,
                    "Elevação vertical-3D esperada ~{}°, obtida {:.2}° ({:?})",
                    elev_deg, est.elevation_deg, algo
                );
            }
        }
    }

    #[test]
    fn test_vertical_two_nodes_at_different_heights_triangulate_3d() {
        use crate::room::{
            signed_angle_diff_deg, triangulate_active_nodes, wrap_deg_360, ActiveNodeRay,
            WarehouseConfig,
        };

        let sr = 32000;
        let mut wh = WarehouseConfig::default();
        wh.width = 4.0;
        wh.height = 3.0;
        wh.source_z = 1.3;

        // Nó A alto na parede esquerda-topo (z=2.8m) e Nó B baixo no tripé direita-topo (z=0.9m)
        let node_a = (0.6_f64, 0.4_f64, 2.8_f64, 150.0_f64);
        let node_b = (3.4_f64, 0.5_f64, 0.9_f64, 210.0_f64);
        let src = (2.1_f64, 2.1_f64, 1.3_f64);

        let mut rays = Vec::new();
        for (nid, &(nx, ny, nz, dir)) in [("Nó A", &node_a), ("Nó B", &node_b)].iter() {
            let dx = src.0 - nx;
            let dy = src.1 - ny;
            let dz = src.2 - nz;
            let dxy = dx.hypot(dy);
            let world_deg = dx.atan2(-dy).to_degrees();
            let local_az = signed_angle_diff_deg(world_deg, dir);
            let elev_deg = dz.atan2(dxy).to_degrees();

            let mut eng = TdoaEngine::new(sr);
            eng.set_mount(ArrayMount::Vertical);
            let sigs = vertical_3d_signal(local_az, elev_deg, sr, eng.window_len());
            let est = eng.process_with_options(
                &sigs[0], &sigs[1], &sigs[2], sr, 30.0, DoaAlgorithm::SrpPhat, None,
            );
            assert!(est.active);

            let dist3d = (dxy * dxy + dz * dz).sqrt();
            rays.push(ActiveNodeRay {
                node_id: (*nid).to_string(),
                x: nx,
                y: ny,
                z: nz,
                mount: ArrayMount::Vertical,
                world_deg: wrap_deg_360(est.raw_angle_deg + dir),
                local_deg: est.raw_angle_deg,
                mode: "180".to_string(),
                confidence: est.confidence,
                spl_db: 85.0 - 20.0 * dist3d.log10(),
                direction_deg: dir,
                srp_polar: est.srp_polar,
            });
        }

        let tri = triangulate_active_nodes(&rays, &wh);
        assert_eq!(tri.len(), 1);
        let pos_err = (tri[0].x - src.0).hypot(tri[0].y - src.1);
        assert!(
            pos_err < 0.15,
            "Triangulação com nós em alturas 2.8m e 0.9m deveria convergir em (2.1, 2.1); obteve ({:.3}, {:.3}) err={:.3}m",
            tri[0].x, tri[0].y, pos_err
        );
    }

    #[test]
    fn test_sector_180_rejects_rear_sources_and_accepts_front() {
        let sr = 32000;
        let mut engine = TdoaEngine::new(sr);
        engine.set_sector_180(true);
        let win = engine.window_len();

        // Fonte pela frente (+35°) deve ativar dentro do setor frontal
        let s_front = synthetic_delayed_impulse(35.0, sr, win);
        let est_front = engine.process_with_options(
            &s_front[0], &s_front[1], &s_front[2], sr, 30.0, DoaAlgorithm::SrpPhat, None,
        );
        assert!(est_front.active, "Fonte frontal (+35°) deveria ativar no modo 180°");
        assert!(est_front.angle_deg.abs() <= 90.0);

        // Fonte vinda pelas costas (-135° / +160°) NÃO deve ativar o nó em modo 180°
        for &rear_deg in &[-135.0_f64, 160.0_f64, 180.0_f64] {
            let mut eng_rear = TdoaEngine::new(sr);
            eng_rear.set_sector_180(true);
            let s_rear = synthetic_delayed_impulse(rear_deg, sr, win);
            let est_rear = eng_rear.process_with_options(
                &s_rear[0], &s_rear[1], &s_rear[2], sr, 30.0, DoaAlgorithm::SrpPhat, None,
            );
            assert!(
                !est_rear.active,
                "Modo 180° não deveria ativar som vindo de trás ({}°), obteve angle={:.1}°",
                rear_deg, est_rear.angle_deg
            );
        }

        // Em modo 360°, a mesma fonte traseira (-135°) deve ativar normalmente
        let mut eng_360 = TdoaEngine::new(sr);
        eng_360.set_sector_180(false);
        let s_rear = synthetic_delayed_impulse(-135.0, sr, win);
        let est_360 = eng_360.process_with_options(
            &s_rear[0], &s_rear[1], &s_rear[2], sr, 30.0, DoaAlgorithm::SrpPhat, None,
        );
        assert!(est_360.active, "Modo 360° deveria detectar som traseiro (-135°)");
    }
}
