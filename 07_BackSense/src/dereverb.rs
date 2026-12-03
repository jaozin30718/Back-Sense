//! Dereverberação WPE (Weighted Prediction Error) online em sub-bandas STFT:
//! - Mesma janela sqrt-Hann COLA do denoiser (`N_FFT = 512`, `HOP = 256` -> ~16 ms a 32 kHz)
//! - Filtro preditivo multiquadro com atraso `WPE_DELAY = 2` (~16 ms) e `WPE_TAPS = 16` taps,
//!   preservando o som direto e as primeiras reflexões úteis enquanto atenua a cauda tardia
//! - Atualização RLS por bin estabilizada por variância instantânea `|y|^2`, simetrização
//!   Hermitiana de `P`, trava de norma em `g` e limite de ganho `|Z| <= |X|`

use rustfft::{num_complex::Complex, Fft, FftPlanner};
use std::collections::VecDeque;
use std::f64::consts::PI;
use std::sync::Arc;

use crate::spectral::{STFT_BINS, STFT_HOP, STFT_N_FFT};

const WPE_DELAY: usize = 2;
const WPE_TAPS: usize = 16;
const WPE_HIST: usize = WPE_DELAY + WPE_TAPS;
const WPE_ALPHA: f64 = 0.995;
const WPE_LAMBDA_FLOOR: f64 = 1e-8;
const WPE_MIN_XT_ENERGY: f64 = 1e-9;
const WPE_G_MAX_NORM2: f64 = 4.0;
const WPE_P_TRACE_MAX: f64 = 1e6;

/// Processador STFT Overlap-Add de dereverberação WPE online por canal.
pub struct WpeDereverbChannel {
    window: [f64; STFT_N_FFT],
    fft_fwd: Arc<dyn Fft<f64>>,
    fft_inv: Arc<dyn Fft<f64>>,
    in_buf: VecDeque<f64>,
    ola_acc: [f64; STFT_N_FFT],
    out_fifo: VecDeque<f64>,
    fft_buf: [Complex<f64>; STFT_N_FFT],
    hist: Vec<Complex<f64>>,
    frame_idx: u64,
    g: Vec<Complex<f64>>,
    p_inv: Vec<Complex<f64>>,
    z_bins: Vec<Complex<f64>>,
}

impl WpeDereverbChannel {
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
            hist: vec![Complex::new(0.0, 0.0); WPE_HIST * STFT_BINS],
            frame_idx: 0,
            g: vec![Complex::new(0.0, 0.0); STFT_BINS * WPE_TAPS],
            p_inv: vec![Complex::new(0.0, 0.0); STFT_BINS * WPE_TAPS * WPE_TAPS],
            z_bins: vec![Complex::new(0.0, 0.0); STFT_BINS],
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
        self.hist.fill(Complex::new(0.0, 0.0));
        self.frame_idx = 0;
        self.g.fill(Complex::new(0.0, 0.0));
        self.z_bins.fill(Complex::new(0.0, 0.0));
        self.p_inv.fill(Complex::new(0.0, 0.0));
        for k in 0..STFT_BINS {
            let base = k * WPE_TAPS * WPE_TAPS;
            for i in 0..WPE_TAPS {
                self.p_inv[base + i * WPE_TAPS + i] = Complex::new(1.0, 0.0);
            }
        }
    }

    /// Processa `samples` in-place aplicando dereverberação WPE com intensidade `strength_pct` (0..100).
    pub fn process_block(&mut self, samples: &mut [f64], strength_pct: f64) {
        for &s in samples.iter() {
            self.in_buf.push_back(s);
        }

        while self.in_buf.len() >= STFT_N_FFT {
            self.process_frame(strength_pct);
            for _ in 0..STFT_HOP {
                self.in_buf.pop_front();
            }
        }

        for s in samples.iter_mut() {
            *s = self.out_fifo.pop_front().unwrap_or(0.0);
        }
    }

    fn process_frame(&mut self, strength_pct: f64) {
        for i in 0..STFT_N_FFT {
            self.fft_buf[i] = Complex::new(self.in_buf[i] * self.window[i], 0.0);
        }
        self.fft_fwd.process(&mut self.fft_buf);

        let strength = (strength_pct.clamp(0.0, 100.0)) / 100.0;
        self.z_bins[0] = self.fft_buf[0];
        self.z_bins[STFT_BINS - 1] = self.fft_buf[STFT_BINS - 1];

        let can_predict = self.frame_idx >= (WPE_HIST as u64);

        for k in 1..(STFT_BINS - 1) {
            let x = self.fft_buf[k];
            let mut z = x;

            if can_predict {
                let mut xt = [Complex::new(0.0, 0.0); WPE_TAPS];
                let mut xt_energy = 0.0_f64;
                for j in 0..WPE_TAPS {
                    let slot = ((self.frame_idx - (WPE_DELAY as u64) - (j as u64))
                        % (WPE_HIST as u64)) as usize;
                    let v = self.hist[slot * STFT_BINS + k];
                    xt[j] = v;
                    xt_energy += v.norm_sqr();
                }

                let gk = &mut self.g[k * WPE_TAPS..(k + 1) * WPE_TAPS];
                let pk = &mut self.p_inv[k * WPE_TAPS * WPE_TAPS..(k + 1) * WPE_TAPS * WPE_TAPS];

                let mut pred = Complex::new(0.0, 0.0);
                for j in 0..WPE_TAPS {
                    pred += gk[j].conj() * xt[j];
                }
                let y = x - pred;

                if xt_energy > WPE_MIN_XT_ENERGY {
                    let lam = y.norm_sqr().max(WPE_LAMBDA_FLOOR);
                    let mut px = [Complex::new(0.0, 0.0); WPE_TAPS];
                    for i in 0..WPE_TAPS {
                        let row = i * WPE_TAPS;
                        let mut acc = Complex::new(0.0, 0.0);
                        for j in 0..WPE_TAPS {
                            acc += pk[row + j] * xt[j];
                        }
                        px[i] = acc;
                    }

                    let mut quad_re = 0.0_f64;
                    for i in 0..WPE_TAPS {
                        quad_re += (xt[i].conj() * px[i]).re;
                    }
                    let den = WPE_ALPHA * lam + quad_re;

                    if den.is_finite() && den > 1e-18 {
                        let inv_den = 1.0 / den;
                        let mut kv = [Complex::new(0.0, 0.0); WPE_TAPS];
                        for i in 0..WPE_TAPS {
                            kv[i] = px[i] * inv_den;
                        }

                        let y_conj = y.conj();
                        for i in 0..WPE_TAPS {
                            gk[i] += kv[i] * y_conj;
                        }

                        let mut xp = [Complex::new(0.0, 0.0); WPE_TAPS];
                        for j in 0..WPE_TAPS {
                            let mut acc = Complex::new(0.0, 0.0);
                            for i in 0..WPE_TAPS {
                                acc += xt[i].conj() * pk[i * WPE_TAPS + j];
                            }
                            xp[j] = acc;
                        }

                        let inv_alpha = 1.0 / WPE_ALPHA;
                        for i in 0..WPE_TAPS {
                            let row = i * WPE_TAPS;
                            for j in 0..WPE_TAPS {
                                pk[row + j] = (pk[row + j] - kv[i] * xp[j]) * inv_alpha;
                            }
                        }

                        // Mantém P Hermitiana, diagonal real e verifica limites numéricos
                        let mut p_trace = 0.0_f64;
                        let mut p_ok = true;
                        for i in 0..WPE_TAPS {
                            let d_idx = i * WPE_TAPS + i;
                            let diag = pk[d_idx].re;
                            if !diag.is_finite() {
                                p_ok = false;
                                break;
                            }
                            pk[d_idx] = Complex::new(diag, 0.0);
                            p_trace += diag;
                            for j in (i + 1)..WPE_TAPS {
                                let a = pk[i * WPE_TAPS + j];
                                let b = pk[j * WPE_TAPS + i];
                                let avg = (a + b.conj()) * 0.5;
                                if !avg.re.is_finite() || !avg.im.is_finite() {
                                    p_ok = false;
                                    break;
                                }
                                pk[i * WPE_TAPS + j] = avg;
                                pk[j * WPE_TAPS + i] = avg.conj();
                            }
                            if !p_ok {
                                break;
                            }
                        }

                        let mut g_norm2 = 0.0_f64;
                        let mut g_ok = true;
                        for i in 0..WPE_TAPS {
                            if !gk[i].re.is_finite() || !gk[i].im.is_finite() {
                                g_ok = false;
                                break;
                            }
                            g_norm2 += gk[i].norm_sqr();
                        }

                        if !p_ok || !g_ok || !p_trace.is_finite() || p_trace > WPE_P_TRACE_MAX {
                            gk.fill(Complex::new(0.0, 0.0));
                            pk.fill(Complex::new(0.0, 0.0));
                            for i in 0..WPE_TAPS {
                                pk[i * WPE_TAPS + i] = Complex::new(1.0, 0.0);
                            }
                        } else if g_norm2 > WPE_G_MAX_NORM2 {
                            let scale = (WPE_G_MAX_NORM2 / g_norm2).sqrt();
                            for i in 0..WPE_TAPS {
                                gk[i] *= scale;
                            }
                        }
                    }
                }

                z = x - pred * strength;
                if !z.re.is_finite() || !z.im.is_finite() {
                    z = x;
                } else {
                    let z2 = z.norm_sqr();
                    let x2 = x.norm_sqr();
                    if z2 > x2 && z2 > 0.0 {
                        z *= (x2 / z2).sqrt();
                    }
                }
            }

            self.z_bins[k] = z;
        }

        // Armazena espectro original de entrada no histórico antes da síntese
        let hist_slot = (self.frame_idx % (WPE_HIST as u64)) as usize;
        let hist_base = hist_slot * STFT_BINS;
        for k in 0..STFT_BINS {
            self.hist[hist_base + k] = self.fft_buf[k];
        }

        // Aplica espectro limpo mantendo simetria conjugada para IFFT real
        self.fft_buf[0] = self.z_bins[0];
        self.fft_buf[STFT_N_FFT / 2] = self.z_bins[STFT_BINS - 1];
        for k in 1..(STFT_N_FFT / 2) {
            let z = self.z_bins[k];
            self.fft_buf[k] = z;
            self.fft_buf[STFT_N_FFT - k] = z.conj();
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

        self.frame_idx = self.frame_idx.saturating_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_wpe_zero_strength_is_unity_reconstruction() {
        let mut ch = WpeDereverbChannel::new();
        let total = 4096;
        let input: Vec<f64> = (0..total)
            .map(|i| 0.5 * (2.0 * PI * 880.0 * (i as f64) / 32000.0).sin())
            .collect();
        let mut out = input.clone();
        ch.process_block(&mut out, 0.0);

        let mut max_err = 0.0_f64;
        for i in (STFT_N_FFT + 256)..total {
            let err = (out[i] - input[i - STFT_N_FFT]).abs();
            if err > max_err {
                max_err = err;
            }
        }
        assert!(
            max_err < 1e-9,
            "Reconstrução COLA com força 0% deveria ser unitária, erro={}",
            max_err
        );
    }

    #[test]
    fn test_wpe_reduces_late_reverb_tail() {
        let fs = 32000usize;
        let total = 96000usize;
        let period = 9600usize;
        let on = 1920usize;

        let mut st = 0x517C_C1B7_2722_0A95_u64;
        let mut next_u = || -> f64 {
            st = st
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (((st >> 32) as u32) as f64 / (u32::MAX as f64)) * 2.0 - 1.0
        };

        let mut dry = vec![0.0_f64; total];
        for s in (0..total).step_by(period) {
            let end = (s + on).min(total);
            for sample in &mut dry[s..end] {
                *sample = 0.3 * next_u();
            }
        }

        // RIR esparsa sintética com T60 = 0,6 s
        let mut taps: Vec<(usize, f64)> = Vec::with_capacity(1121);
        taps.push((0, 1.0));
        for m in (640..9600).step_by(8) {
            let h = 0.5 * next_u() * (-6.91 * ((m as f64) / (fs as f64)) / 0.6).exp();
            taps.push((m, h));
        }

        let mut wet = vec![0.0_f64; total];
        for n in 0..total {
            let mut acc = 0.0_f64;
            for &(m, h) in &taps {
                if m > n {
                    break;
                }
                acc += h * dry[n - m];
            }
            wet[n] = acc;
        }

        let mut ch = WpeDereverbChannel::new();
        let mut out = wet.clone();
        for chunk in out.chunks_mut(240) {
            ch.process_block(chunk, 100.0);
        }

        let mut tail_in = 0.0_f64;
        let mut tail_out = 0.0_f64;
        let mut burst_in = 0.0_f64;
        let mut burst_out = 0.0_f64;

        let mut s = 4 * period;
        while s + period + STFT_N_FFT <= total {
            for i in (s + on + 2560)..(s + on + 7680) {
                tail_in += wet[i] * wet[i];
                tail_out += out[i + STFT_N_FFT] * out[i + STFT_N_FFT];
            }
            for i in (s + 320)..(s + on) {
                burst_in += wet[i] * wet[i];
                burst_out += out[i + STFT_N_FFT] * out[i + STFT_N_FFT];
            }
            s += period;
        }

        let tail_red_db = 10.0 * (tail_in / tail_out.max(1e-18)).log10();
        let burst_diff_db = 10.0 * (burst_out / burst_in.max(1e-18)).log10();

        assert!(
            tail_red_db >= 2.5,
            "WPE deveria reduzir cauda tardia em >= 2.5 dB (obteve {:.2} dB)",
            tail_red_db
        );
        assert!(
            burst_diff_db >= -1.5,
            "WPE não deveria degradar sinal direto além de -1.5 dB (obteve {:.2} dB)",
            burst_diff_db
        );
    }
}

