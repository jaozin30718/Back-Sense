//! Extrator de espectro de ruído de fundo e subtrator espectral STFT (Overlap-Add):
//! - Janelamento COLA exato (sqrt-Hann na análise e síntese -> reconstrução unitária 1.0)
//! - Captura manual do perfil espectral de ruído de fundo (periodograma médio)
//! - Rastreamento adaptativo opcional (Minimum Statistics / Martin-Doblinger em 2 sub-janelas)
//! - Supressão via SNR a priori (Decision-Directed Ephraim-Malah) + suavização espectral
//!   para eliminar "musical noise" preservando inteligibilidade de voz.

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::Arc;

pub const STFT_N_FFT: usize = 512;
pub const STFT_HOP: usize = 256; // 50% de sobreposição
pub const STFT_BINS: usize = STFT_N_FFT / 2 + 1; // 257 bins (0..Nyquist)
pub const DISPLAY_BINS: usize = 128;

/// Perfil espectral compartilhado do ruído de fundo (`noise_psd` por bin STFT).
pub struct NoiseProfile {
    sample_rate: u32,
    noise_psd: [f64; STFT_BINS],
    profile_ready: bool,

    // Estado da captura manual (botão "Capturar Ruído")
    capturing: bool,
    capture_total_frames: usize,
    capture_done_frames: usize,
    capture_accum: [f64; STFT_BINS],

    // Estado do rastreador adaptativo (Minimum Statistics em 2 sub-janelas)
    smoothed_psd: [f64; STFT_BINS],
    min_a: [f64; STFT_BINS],
    min_b: [f64; STFT_BINS],
    subwin_frames: usize,
    adaptive_init: bool,
    window_sum: f64,
}

impl NoiseProfile {
    pub fn new(sample_rate: u32) -> Self {
        let mut w_sum = 0.0;
        for i in 0..STFT_N_FFT {
            w_sum += (PI * (i as f64 + 0.5) / (STFT_N_FFT as f64)).sin();
        }
        Self {
            sample_rate: sample_rate.max(8000),
            noise_psd: [0.0; STFT_BINS],
            profile_ready: false,
            capturing: false,
            capture_total_frames: 0,
            capture_done_frames: 0,
            capture_accum: [0.0; STFT_BINS],
            smoothed_psd: [0.0; STFT_BINS],
            min_a: [f64::INFINITY; STFT_BINS],
            min_b: [f64::INFINITY; STFT_BINS],
            subwin_frames: 0,
            adaptive_init: false,
            window_sum: w_sum,
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: u32) {
        let sr = sample_rate.max(8000);
        if sr != self.sample_rate {
            self.sample_rate = sr;
            self.reset();
        }
    }

    pub fn reset(&mut self) {
        self.noise_psd.fill(0.0);
        self.profile_ready = false;
        self.capturing = false;
        self.capture_total_frames = 0;
        self.capture_done_frames = 0;
        self.capture_accum.fill(0.0);
        self.smoothed_psd.fill(0.0);
        self.min_a.fill(f64::INFINITY);
        self.min_b.fill(f64::INFINITY);
        self.subwin_frames = 0;
        self.adaptive_init = false;
    }

    /// Inicia captura manual do ruído de fundo por `duration_sec` segundos (ex.: 1.5 s).
    pub fn start_capture(&mut self, duration_sec: f64) {
        let frames = ((duration_sec.clamp(0.2, 5.0) * (self.sample_rate as f64))
            / (STFT_HOP as f64))
            .round() as usize;
        self.capturing = true;
        self.capture_total_frames = frames.max(8);
        self.capture_done_frames = 0;
        self.capture_accum.fill(0.0);
    }

    pub fn is_ready(&self) -> bool {
        self.profile_ready
    }

    pub fn is_capturing(&self) -> bool {
        self.capturing
    }

    pub fn capture_progress(&self) -> f64 {
        if !self.capturing || self.capture_total_frames == 0 {
            return if self.profile_ready { 1.0 } else { 0.0 };
        }
        (self.capture_done_frames as f64 / self.capture_total_frames as f64).clamp(0.0, 1.0)
    }

    /// Alimenta um frame de potência espectral `|X[k]|^2` para captura manual e/ou rastreamento adaptativo.
    pub fn observe_frame(&mut self, mag_sq: &[f64; STFT_BINS], adaptive_enabled: bool) {
        // 1. Captura manual em andamento
        if self.capturing {
            for k in 0..STFT_BINS {
                self.capture_accum[k] += mag_sq[k];
            }
            self.capture_done_frames += 1;

            // Pré-visualiza média parcial em tempo real na UI
            let inv = 1.0 / (self.capture_done_frames as f64);
            for k in 0..STFT_BINS {
                self.noise_psd[k] = self.capture_accum[k] * inv;
            }
            self.profile_ready = true;

            if self.capture_done_frames >= self.capture_total_frames {
                self.capturing = false;
                self.smoothed_psd = self.noise_psd;
                self.min_a = self.noise_psd;
                self.min_b = self.noise_psd;
                self.adaptive_init = true;
            }
            return;
        }

        // 2. Rastreamento adaptativo opcional (Minimum Statistics em 2 sub-janelas de ~0.75 s)
        if !adaptive_enabled {
            return;
        }

        if !self.adaptive_init {
            self.smoothed_psd = *mag_sq;
            self.min_a = *mag_sq;
            self.min_b = *mag_sq;
            self.subwin_frames = 0;
            self.adaptive_init = true;
            return;
        }

        let subwin_limit = ((0.75 * (self.sample_rate as f64)) / (STFT_HOP as f64))
            .round()
            .max(12.0) as usize;

        for k in 0..STFT_BINS {
            self.smoothed_psd[k] = 0.80 * self.smoothed_psd[k] + 0.20 * mag_sq[k];
            if self.smoothed_psd[k] < self.min_a[k] {
                self.min_a[k] = self.smoothed_psd[k];
            }
        }

        self.subwin_frames += 1;
        if self.subwin_frames >= subwin_limit {
            self.subwin_frames = 0;
            self.min_b = self.min_a;
            self.min_a = self.smoothed_psd;
            if !self.profile_ready {
                // Conclui primeira sub-janela de warmup com o piso mínimo real
                for k in 0..STFT_BINS {
                    self.noise_psd[k] = self.min_b[k] * 1.35;
                }
                self.profile_ready = true;
                return;
            }
        }

        if !self.profile_ready {
            return;
        }

        for k in 0..STFT_BINS {
            // Fator de correção de viés (~1.35) do mínimo de periodogramas suavizados
            let floor_est = self.min_a[k].min(self.min_b[k]) * 1.35;
            let rate = if self.smoothed_psd[k] < 2.2 * self.noise_psd[k].max(1e-12) {
                0.035 // Pausa silenciosa: adapta mais rápido
            } else {
                0.002 // Sinal ativo: adapta bem devagar para não apagar voz contínua
            };
            self.noise_psd[k] = (1.0 - rate) * self.noise_psd[k] + rate * floor_est;
        }
    }

    pub fn psd(&self) -> &[f64; STFT_BINS] {
        &self.noise_psd
    }

    /// Retorna o perfil de ruído em potência normalizada full-scale `[-1, 1]^2` para ponderação espectral SNR no TDOA/SRP-PHAT.
    pub fn to_unit_power_bins(&self) -> Option<[f64; STFT_BINS]> {
        if !self.profile_ready {
            return None;
        }
        let scale_sq = (2.0 / self.window_sum.max(1.0)).powi(2);
        let mut out = [0.0_f64; STFT_BINS];
        for i in 0..STFT_BINS {
            out[i] = self.noise_psd[i] * scale_sq;
        }
        Some(out)
    }

    /// Converte o perfil extraído em 128 bandas `dBFS` compatíveis com a escala do gráfico FFT da UI.
    pub fn to_display_bins_db(&self) -> Vec<f32> {
        if !self.profile_ready {
            return vec![-96.0; DISPLAY_BINS];
        }
        let mut out = Vec::with_capacity(DISPLAY_BINS);
        // Normalização equivalente à escala da janela Hann de análise para comparar dBFS com SpectrumAnalyzer
        let scale_factor = 2.0 / self.window_sum.max(1.0);
        for i in 0..DISPLAY_BINS {
            let k0 = i * 2;
            let k1 = (k0 + 1).min(STFT_BINS - 1);
            let p_max = self.noise_psd[k0].max(self.noise_psd[k1]);
            let amp = p_max.sqrt() * scale_factor;
            let db = (20.0 * amp.max(1e-5).log10()).clamp(-96.0, 0.0) as f32;
            out.push(db);
        }
        out
    }
}

/// Processador STFT Overlap-Add por canal para subtração espectral de ruído de fundo.
pub struct SpectralDenoiserChannel {
    window: [f64; STFT_N_FFT],
    fft_fwd: Arc<dyn Fft<f64>>,
    fft_inv: Arc<dyn Fft<f64>>,
    in_buf: VecDeque<f64>,
    ola_acc: [f64; STFT_N_FFT],
    out_fifo: VecDeque<f64>,
    fft_buf: [Complex<f64>; STFT_N_FFT],
    prev_clean_psd: [f64; STFT_BINS],
    gain_bins: [f64; STFT_BINS],
    gain_smooth: [f64; STFT_BINS],
}

impl SpectralDenoiserChannel {
    pub fn new() -> Self {
        let mut planner = FftPlanner::new();
        let fft_fwd = planner.plan_fft_forward(STFT_N_FFT);
        let fft_inv = planner.plan_fft_inverse(STFT_N_FFT);

        // Janela sqrt-Hann garante COLA exato: w[n]^2 + w[n + N/2]^2 == 1.0
        let mut window = [0.0_f64; STFT_N_FFT];
        for i in 0..STFT_N_FFT {
            window[i] = (PI * ((i as f64) + 0.5) / (STFT_N_FFT as f64)).sin();
        }

        let mut ch = Self {
            window,
            fft_fwd,
            fft_inv,
            in_buf: VecDeque::with_capacity(STFT_N_FFT * 2),
            ola_acc: [0.0; STFT_N_FFT],
            out_fifo: VecDeque::with_capacity(STFT_N_FFT * 2),
            fft_buf: [Complex::new(0.0, 0.0); STFT_N_FFT],
            prev_clean_psd: [0.0; STFT_BINS],
            gain_bins: [1.0; STFT_BINS],
            gain_smooth: [1.0; STFT_BINS],
        };
        ch.reset();
        ch
    }

    pub fn reset(&mut self) {
        self.in_buf.clear();
        self.ola_acc.fill(0.0);
        self.out_fifo.clear();
        // Pré-preenche latência algorítmica fixa (N_FFT) garantindo saída 1-para-1 síncrona
        for _ in 0..STFT_N_FFT {
            self.out_fifo.push_back(0.0);
        }
        self.prev_clean_psd.fill(0.0);
        self.gain_bins.fill(1.0);
        self.gain_smooth.fill(1.0);
    }

    /// Processa `samples` in-place (ou apenas observa o espectro se `apply_subtraction == false`).
    pub fn process_block(
        &mut self,
        samples: &mut [f64],
        profile: &mut NoiseProfile,
        update_profile: bool,
        adaptive_enabled: bool,
        apply_subtraction: bool,
        strength_pct: f64,
        floor_db: f64,
    ) {
        for &s in samples.iter() {
            self.in_buf.push_back(s);
        }

        while self.in_buf.len() >= STFT_N_FFT {
            self.process_frame(
                profile,
                update_profile,
                adaptive_enabled,
                apply_subtraction,
                strength_pct,
                floor_db,
            );
            for _ in 0..STFT_HOP {
                self.in_buf.pop_front();
            }
        }

        if apply_subtraction {
            for s in samples.iter_mut() {
                *s = self.out_fifo.pop_front().unwrap_or(0.0);
            }
        } else {
            // Mantém out_fifo alinhado caso esteja apenas capturando perfil antes de ligar a subtração
            for _ in 0..samples.len() {
                let _ = self.out_fifo.pop_front();
            }
        }
    }

    fn process_frame(
        &mut self,
        profile: &mut NoiseProfile,
        update_profile: bool,
        adaptive_enabled: bool,
        apply_subtraction: bool,
        strength_pct: f64,
        floor_db: f64,
    ) {
        for i in 0..STFT_N_FFT {
            self.fft_buf[i] = Complex::new(self.in_buf[i] * self.window[i], 0.0);
        }
        self.fft_fwd.process(&mut self.fft_buf);

        let mut mag_sq = [0.0_f64; STFT_BINS];
        for k in 0..STFT_BINS {
            mag_sq[k] = self.fft_buf[k].norm_sqr();
        }

        if update_profile {
            profile.observe_frame(&mag_sq, adaptive_enabled);
        }

        if !apply_subtraction {
            // Reconstrução direta limpa mantendo o estado de saída pronto
            for k in 0..STFT_BINS {
                self.prev_clean_psd[k] = mag_sq[k];
            }
        } else if profile.is_ready() {
            // Subtração espectral Ephraim-Malah (Decision-Directed) com fator de sobressubtração
            let alpha = 0.4 + 2.4 * (strength_pct.clamp(0.0, 100.0) / 100.0);
            let g_min = 10.0_f64.powf(floor_db.clamp(-48.0, -3.0) / 20.0);
            let noise_psd = profile.psd();
            const DD_BETA: f64 = 0.90;

            for k in 0..STFT_BINS {
                let n_k = noise_psd[k].max(1e-14);
                let gamma_k = (mag_sq[k] / n_k).min(1e6);
                let prev_snr = (self.prev_clean_psd[k] / n_k).min(1e6);
                let xi_k = DD_BETA * prev_snr + (1.0 - DD_BETA) * (gamma_k - 1.0).max(0.0);

                let g = (xi_k / (xi_k + alpha)).clamp(g_min, 1.0);
                self.gain_bins[k] = g;
                self.prev_clean_psd[k] = (g * g) * mag_sq[k];
            }

            // Suavização espectral entre bins vizinhos (0.2 / 0.6 / 0.2) elimina "musical noise"
            self.gain_smooth[0] = self.gain_bins[0];
            self.gain_smooth[STFT_BINS - 1] = self.gain_bins[STFT_BINS - 1];
            for k in 1..(STFT_BINS - 1) {
                self.gain_smooth[k] = 0.2 * self.gain_bins[k - 1]
                    + 0.6 * self.gain_bins[k]
                    + 0.2 * self.gain_bins[k + 1];
            }

            // Aplica ganhos reais mantendo fase original e simetria conjugada
            self.fft_buf[0] *= self.gain_smooth[0];
            self.fft_buf[STFT_N_FFT / 2] *= self.gain_smooth[STFT_N_FFT / 2];
            for k in 1..(STFT_N_FFT / 2) {
                let g = self.gain_smooth[k];
                self.fft_buf[k] *= g;
                self.fft_buf[STFT_N_FFT - k] = self.fft_buf[k].conj();
            }
        }

        // IFFT + normalização + janela de síntese COLA
        self.fft_inv.process(&mut self.fft_buf);
        let inv_n = 1.0 / (STFT_N_FFT as f64);
        for i in 0..STFT_N_FFT {
            self.ola_acc[i] += self.fft_buf[i].re * inv_n * self.window[i];
        }

        for i in 0..STFT_HOP {
            self.out_fifo.push_back(self.ola_acc[i]);
        }
        self.ola_acc.copy_within(STFT_HOP..STFT_N_FFT, 0);
        self.ola_acc[(STFT_N_FFT - STFT_HOP)..STFT_N_FFT].fill(0.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_cola_unity_reconstruction() {
        let mut ch = SpectralDenoiserChannel::new();
        let mut prof = NoiseProfile::new(32000);
        // Sem perfil capturado, reconstrução deve ser unitária após latência inicial
        let total = 4096;
        let input: Vec<f64> = (0..total)
            .map(|i| 0.5 * (2.0 * PI * 880.0 * (i as f64) / 32000.0).sin())
            .collect();
        let mut out = input.clone();
        ch.process_block(&mut out, &mut prof, false, false, true, 80.0, -24.0);

        // Verifica região após a latência inicial de STFT_N_FFT amostras
        let mut max_err = 0.0_f64;
        for i in (STFT_N_FFT + 256)..total {
            let err = (out[i] - input[i - STFT_N_FFT]).abs();
            if err > max_err {
                max_err = err;
            }
        }
        assert!(
            max_err < 1e-10,
            "Erro de reconstrução COLA esperado ~0, obteve {}",
            max_err
        );
    }

    #[test]
    fn test_noise_capture_and_spectral_subtraction_reduces_stationary_noise() {
        let sr = 32000;
        let mut prof = NoiseProfile::new(sr);
        let mut ch = SpectralDenoiserChannel::new();

        // Gera ruído estacionário (soma de tons + pseudo-ruído) por 1.2s para captura
        prof.start_capture(1.0);
        let noise_block = |offset: usize, len: usize| -> Vec<f64> {
            (0..len)
                .map(|i| {
                    let t = ((offset + i) as f64) / (sr as f64);
                    0.08 * (2.0 * PI * 320.0 * t).sin()
                        + 0.06 * (2.0 * PI * 1950.0 * t).cos()
                        + 0.04 * (2.0 * PI * 4200.0 * t).sin()
                })
                .collect()
        };

        let mut cursor = 0usize;
        while prof.is_capturing() {
            let mut blk = noise_block(cursor, 240);
            cursor += 240;
            ch.process_block(&mut blk, &mut prof, true, false, false, 80.0, -24.0);
        }
        assert!(prof.is_ready());

        // Agora aplica subtração espectral sobre o ruído puro e sobre voz + ruído
        ch.reset();
        let mut noise_out = noise_block(cursor, 4096);
        ch.process_block(&mut noise_out, &mut prof, false, false, true, 90.0, -24.0);
        let rms_in: f64 = (noise_block(cursor, 4096).iter().map(|x| x * x).sum::<f64>() / 4096.0).sqrt();
        let tail = &noise_out[1024..];
        let rms_out: f64 = (tail.iter().map(|x| x * x).sum::<f64>() / (tail.len() as f64)).sqrt();

        assert!(
            rms_out < rms_in * 0.25,
            "Subtração espectral deveria reduzir fortemente ruído capturado (in={:.4}, out={:.4})",
            rms_in,
            rms_out
        );

        // Verifica conservação de sinal novo (tom de 1000 Hz não presente no perfil de ruído)
        ch.reset();
        let mut tone_plus_noise: Vec<f64> = noise_block(cursor, 4096)
            .into_iter()
            .enumerate()
            .map(|(i, n)| n + 0.45 * (2.0 * PI * 1000.0 * (i as f64) / (sr as f64)).sin())
            .collect();
        ch.process_block(&mut tone_plus_noise, &mut prof, false, false, true, 85.0, -24.0);
        let rms_sig_out: f64 = (tone_plus_noise[1024..].iter().map(|x| x * x).sum::<f64>()
            / ((tone_plus_noise.len() - 1024) as f64))
            .sqrt();
        assert!(
            rms_sig_out > 0.22,
            "Sinal útil fora do ruído deveria ser preservado (rms_out={:.4})",
            rms_sig_out
        );
    }

    #[test]
    fn test_adaptive_noise_tracking_learns_floor() {
        let sr = 32000;
        let mut prof = NoiseProfile::new(sr);
        let mut ch = SpectralDenoiserChannel::new();

        // ~1.8 s de ruído estacionário sem captura manual explícita
        for b in 0..240 {
            let mut blk: Vec<f64> = (0..240)
                .map(|i| {
                    let t = ((b * 240 + i) as f64) / (sr as f64);
                    0.05 * (2.0 * PI * 500.0 * t).sin()
                })
                .collect();
            ch.process_block(&mut blk, &mut prof, true, true, false, 80.0, -24.0);
        }
        assert!(prof.is_ready());
        let bins = prof.to_display_bins_db();
        assert_eq!(bins.len(), DISPLAY_BINS);
        // Bin correspondente a 500 Hz (~index 2 no display de 0..16kHz -> 125 Hz/bin) deve ser claramente maior que silêncio
        assert!(bins[4] > -45.0, "Esperava pico de ruído detectado em ~500 Hz, obteve {:.1} dB", bins[4]);
    }
}
