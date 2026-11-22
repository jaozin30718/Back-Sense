#!/usr/bin/env python3
"""
===============================================================================
INTERFACE GRÁFICA DO DETECTOR ACÚSTICO TRIANGULAR (3x INMP441 - ESP32-S3)
===============================================================================
Visualizador em tempo real otimizado:
  - Player de áudio desacoplado em thread própria (sem engasgos ou silêncio)
  - Cálculo de TDOA/Radar com taxa controlada (evita travamentos com volume alto)
  - Osciloscópio eficiente com decimação (baixo consumo de CPU no X11)
  - Renderização protegida contra exceções numéricas (loop infinito garantido)
===============================================================================
"""

import os
import sys
import math
import time
import glob
import wave
import queue
import socket
import struct
import shutil
import select
import threading
import subprocess
from collections import deque

import numpy as np
import tkinter as tk
from tkinter import ttk, messagebox

# Protocolo do detector
MAGIC = b"DET3"
HEADER_SIZE = 14
SAMPLE_RATE_DEFAULT = 16000
BLOCK_SAMPLES_DEFAULT = 128
SOUND_SPEED = 343.0  # m/s

# Coordenadas físicas dos microfones na placa (metros)
POS_M1 = np.array([0.0823, 0.0262])  # Topo (Norte)
POS_M2 = np.array([0.1423, 0.1301])  # Direita (Leste)
POS_M3 = np.array([0.0211, 0.1317])  # Esquerda (Oeste)

# Cores do tema escuro moderno
COLOR_BG = "#0F1218"
COLOR_CARD = "#171B24"
COLOR_CARD_BORDER = "#262C3A"
COLOR_TEXT_PRIMARY = "#F0F4F8"
COLOR_TEXT_SECONDARY = "#8B96A5"
COLOR_ACCENT = "#2979FF"

# Cores dos 3 canais de áudio
COLOR_M1 = "#00E5FF"  # Ciano elétrico (M1 - Topo)
COLOR_M2 = "#FF9100"  # Laranja neon (M2 - Direita)
COLOR_M3 = "#00E676"  # Verde esmeralda (M3 - Esquerda)
COLOR_ALERT = "#FF3D00"
COLOR_SUCCESS = "#00E676"


def gcc_phat(sig, refsig, fs=16000, max_tau=0.0005, interp=8):
    """Calcula atraso de tempo (TDOA) entre dois microfones via GCC-PHAT."""
    n = sig.shape[0] + refsig.shape[0]
    SIG = np.fft.rfft(sig, n=n)
    REFSIG = np.fft.rfft(refsig, n=n)
    R = SIG * np.conj(REFSIG)
    denom = np.abs(R)
    denom[denom < 1e-9] = 1e-9
    cc = np.fft.irfft(R / denom, n=(interp * n))
    max_shift = int(interp * n / 2)
    if max_tau:
        max_shift = np.minimum(int(interp * fs * max_tau), max_shift)
    cc = np.concatenate((cc[-max_shift:], cc[:max_shift + 1]))
    shift = np.argmax(np.abs(cc)) - max_shift
    return shift / float(interp * fs)


def estimar_direcao(m1, m2, m3, fs=16000):
    """Estima direção do som em graus: 0° = Topo/Norte (M1), +90° = Direita/Leste (M2), -90° = Esquerda/Oeste (M3)."""
    t12 = gcc_phat(m1, m2, fs=fs, max_tau=0.0005)
    t13 = gcc_phat(m1, m3, fs=fs, max_tau=0.0005)
    t23 = gcc_phat(m2, m3, fs=fs, max_tau=0.0005)

    A = np.array([
        POS_M1 - POS_M2,
        POS_M1 - POS_M3,
        POS_M2 - POS_M3
    ])
    b = SOUND_SPEED * np.array([t12, t13, t23])
    u, _, _, _ = np.linalg.lstsq(A, b, rcond=None)
    dx, dy = -u[0], u[1]
    if math.isnan(dx) or math.isnan(dy):
        return 0.0, 0.0, 0.0, 0.0
    ang = math.degrees(math.atan2(dx, dy))
    return ang, t12 * 1e6, t13 * 1e6, t23 * 1e6


class LinuxSerialNativa:
    """Implementação serial nativa em Linux (termios/select) sem depender de pyserial."""
    def __init__(self, porta, baud=921600, timeout=1.0):
        import termios
        import tty
        self.timeout = timeout
        self.fd = os.open(porta, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            tty.setraw(self.fd)
            attrs = termios.tcgetattr(self.fd)
            baud_const = getattr(termios, f"B{baud}", None)
            if baud_const is not None:
                attrs[4] = baud_const
                attrs[5] = baud_const
            attrs[2] |= termios.CLOCAL | termios.CREAD
            attrs[6][termios.VMIN] = 0
            attrs[6][termios.VTIME] = 0
            termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        except Exception:
            os.close(self.fd)
            self.fd = None
            raise

    def read(self, size=1):
        if self.fd is None or size <= 0:
            return b""
        buf = bytearray()
        deadline = time.monotonic() + self.timeout
        while len(buf) < size:
            wait = max(0.0, deadline - time.monotonic())
            rlist, _, _ = select.select([self.fd], [], [], wait)
            if not rlist:
                break
            chunk = os.read(self.fd, size - len(buf))
            if not chunk:
                break
            buf.extend(chunk)
        return bytes(buf)

    def write(self, data):
        if self.fd is None:
            return 0
        if isinstance(data, str):
            data = data.encode("utf-8")
        total = 0
        while total < len(data):
            _, wlist, _ = select.select([], [self.fd], [], self.timeout)
            if not wlist:
                break
            total += os.write(self.fd, data[total:])
        return total

    def close(self):
        if self.fd is not None:
            try:
                os.close(self.fd)
            except OSError:
                pass
            self.fd = None


class AudioOutputThread:
    """Thread dedicada de reprodução de áudio via aplay com jitter buffer anti-engasgo e taxa dinâmica."""
    def __init__(self, sample_rate=16000):
        self.sample_rate = sample_rate
        self.fila_audio = queue.Queue(maxsize=96)  # ~720 ms @ 32 kHz / 240 amostras
        self.prebuffer_ms = 200                    # ~200 ms de colchão inicial antes de soltar no aplay
        self.rodando = False
        self.thread = None
        self.proc = None
        self.sr_proc = sample_rate
        self.canais_proc = 1
        self._limpar_ev = threading.Event()

    def iniciar(self):
        if self.rodando:
            return
        self.rodando = True
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def resetar(self):
        """Esvazia a fila e solicita reinício do jitter buffer (ex.: ao mutar ou pausar)."""
        self._limpar_ev.set()
        while not self.fila_audio.empty():
            try:
                self.fila_audio.get_nowait()
            except queue.Empty:
                break

    def parar(self):
        self.rodando = False
        self.resetar()
        if self.thread and self.thread.is_alive():
            self.thread.join(timeout=0.5)
        self._fechar_proc()

    def enviar_pcm(self, pcm_bytes, num_canais=1, sample_rate=None):
        """Envia bloco PCM para a fila. Se a fila estiver cheia, descarta o mais antigo."""
        if not self.rodando:
            return
        sr = int(sample_rate) if sample_rate else self.sample_rate
        item = (sr, num_canais, pcm_bytes)
        try:
            self.fila_audio.put_nowait(item)
        except queue.Full:
            try:
                # Descarta mais antigo para manter tempo real mesmo após rajadas Wi-Fi
                self.fila_audio.get_nowait()
                self.fila_audio.put_nowait(item)
            except (queue.Empty, queue.Full):
                pass

    def _abrir_proc(self, sample_rate, num_canais):
        if not shutil.which("aplay"):
            return None
        cmd = [
            "aplay", "-q",
            "-f", "S16_LE",
            "-c", str(num_canais),
            "-r", str(sample_rate),
            "-t", "raw",
            "--buffer-time=450000",
            "--period-time=40000"
        ]
        try:
            return subprocess.Popen(cmd, stdin=subprocess.PIPE, bufsize=0)
        except Exception as e:
            print("Erro ao iniciar aplay:", e)
            return None

    def _fechar_proc(self):
        if self.proc:
            try:
                if self.proc.stdin:
                    self.proc.stdin.close()
                self.proc.terminate()
                self.proc.wait(timeout=0.3)
            except Exception:
                pass
            self.proc = None

    def _prebuffer_bytes(self, sample_rate, num_canais):
        return int(sample_rate * num_canais * 2 * (self.prebuffer_ms / 1000.0))

    def _run(self):
        prebuf = bytearray()
        aquecendo = True

        while self.rodando:
            if self._limpar_ev.is_set():
                self._limpar_ev.clear()
                self._fechar_proc()
                prebuf.clear()
                aquecendo = True

            try:
                sr, num_canais, chunk = self.fila_audio.get(timeout=0.35)
            except queue.Empty:
                if self.proc or prebuf:
                    self._fechar_proc()
                    prebuf.clear()
                    aquecendo = True
                continue

            if sr != self.sr_proc or num_canais != self.canais_proc:
                self._fechar_proc()
                self.sr_proc = sr
                self.canais_proc = num_canais
                prebuf.clear()
                aquecendo = True

            if aquecendo:
                prebuf.extend(chunk)
                if len(prebuf) < self._prebuffer_bytes(sr, num_canais):
                    continue
                if not self.proc:
                    self.proc = self._abrir_proc(sr, num_canais)
                    if not self.proc:
                        prebuf.clear()
                        time.sleep(0.1)
                        continue
                data_to_write = bytes(prebuf)
                prebuf.clear()
                aquecendo = False
            else:
                if not self.proc:
                    aquecendo = True
                    prebuf.extend(chunk)
                    continue
                data_to_write = chunk

            try:
                self.proc.stdin.write(data_to_write)
            except (BrokenPipeError, OSError):
                self._fechar_proc()
                prebuf.clear()
                aquecendo = True


class GUIApp:
    def __init__(self, root):
        self.root = root
        self.root.title("Detector Acústico Triangular — 3x INMP441 (ESP32-S3)")
        self.root.geometry("1160x820")
        self.root.minsize(980, 700)
        self.root.configure(bg=COLOR_BG)

        # Estado da conexão e captura
        self.rodando = False
        self.thread_leitura = None
        self.lock = threading.Lock()

        # Buffers de exibição (512 amostras = 32ms de histórico contínuo)
        self.buffer_len = 512
        self.buf_m1 = deque([0] * self.buffer_len, maxlen=self.buffer_len)
        self.buf_m2 = deque([0] * self.buffer_len, maxlen=self.buffer_len)
        self.buf_m3 = deque([0] * self.buffer_len, maxlen=self.buffer_len)

        # Buffer para cálculo de TDOA (acumula ~256 amostras para ótima resolução)
        self.tdoa_hist_m1 = deque(maxlen=256)
        self.tdoa_hist_m2 = deque(maxlen=256)
        self.tdoa_hist_m3 = deque(maxlen=256)
        self.ultimo_calculo_tdoa = 0.0

        # Métricas compartilhadas
        self.rms_m1, self.pk_m1 = 0.0, 0
        self.rms_m2, self.pk_m2 = 0.0, 0
        self.rms_m3, self.pk_m3 = 0.0, 0
        self.ang_som = 0.0
        self.t12_us, self.t13_us, self.t23_us = 0.0, 0.0, 0.0
        self.ultimo_evento_som = 0.0

        # Estatísticas de rede
        self.pacotes_total = 0
        self.pacotes_ult_seg = 0
        self.t_inicio_taxa = time.time()
        self.taxa_pps = 0.0
        self.ip_origem = "Nenhum"
        self.sample_rate = SAMPLE_RATE_DEFAULT

        # Thread de áudio ao vivo
        self.audio_player = AudioOutputThread(self.sample_rate)
        self.audio_player.iniciar()
        self.modo_som_ativo = "mudo"  # "mudo", "m1", "m2", "m3", "stereo"

        # Gravação em WAV
        self.gravando = False
        self.wav_m1, self.wav_m2, self.wav_m3 = [], [], []
        self.tempo_gravacao_inicio = 0.0

        # Variáveis de controle de visualização
        self.vis_m1 = tk.BooleanVar(value=True)
        self.vis_m2 = tk.BooleanVar(value=True)
        self.vis_m3 = tk.BooleanVar(value=True)
        self.escala_onda = tk.DoubleVar(value=1.0)
        self.ultimo_update_labels = 0.0

        # Layout
        self._criar_estilos()
        self._criar_layout()

        # Encerramento limpo
        self.root.protocol("WM_DELETE_WINDOW", self._on_fechar)
        self.root.after(33, self._atualizar_interface)

    def _criar_estilos(self):
        self.style = ttk.Style()
        self.style.theme_use("clam")
        self.style.configure(".", background=COLOR_BG, foreground=COLOR_TEXT_PRIMARY, font=("Sans", 10))
        self.style.configure("Card.TFrame", background=COLOR_CARD, relief="flat")
        self.style.configure("TLabel", background=COLOR_CARD, foreground=COLOR_TEXT_PRIMARY)
        self.style.configure("Header.TLabel", font=("Sans", 12, "bold"), foreground=COLOR_TEXT_PRIMARY)
        self.style.configure("TCombobox", fieldbackground="#1E2330", background="#1E2330", foreground=COLOR_TEXT_PRIMARY)
        self.style.configure("TCheckbutton", background=COLOR_CARD, foreground=COLOR_TEXT_PRIMARY)

    def _criar_layout(self):
        # 1. BARRA SUPERIOR
        top_bar = tk.Frame(self.root, bg=COLOR_CARD, highlightthickness=1, highlightbackground=COLOR_CARD_BORDER)
        top_bar.pack(fill=tk.X, padx=12, pady=(12, 6))

        lbl_tit = tk.Label(top_bar, text="🎛 DETECTOR ACÚSTICO 3x INMP441", bg=COLOR_CARD, fg=COLOR_TEXT_PRIMARY,
                           font=("Sans", 13, "bold"))
        lbl_tit.pack(side=tk.LEFT, padx=14, pady=10)

        tk.Label(top_bar, text="Modo:", bg=COLOR_CARD, fg=COLOR_TEXT_SECONDARY, font=("Sans", 9)).pack(side=tk.LEFT, padx=(10, 2))
        self.var_modo_con = tk.StringVar(value="udp")
        cb_modo = ttk.Combobox(top_bar, textvariable=self.var_modo_con, values=["Wi-Fi UDP", "Cabo USB Serial"],
                               width=16, state="readonly")
        cb_modo.current(0)
        cb_modo.pack(side=tk.LEFT, padx=4)
        cb_modo.bind("<<ComboboxSelected>>", self._on_troca_modo)

        self.lbl_param = tk.Label(top_bar, text="Porta:", bg=COLOR_CARD, fg=COLOR_TEXT_SECONDARY, font=("Sans", 9))
        self.lbl_param.pack(side=tk.LEFT, padx=(12, 2))
        self.var_param = tk.StringVar(value="5005")
        self.ent_param = tk.Entry(top_bar, textvariable=self.var_param, width=8, bg="#1E2330", fg=COLOR_TEXT_PRIMARY,
                                  insertbackground="white", relief="flat")
        self.ent_param.pack(side=tk.LEFT, padx=4)

        self.btn_conectar = tk.Button(top_bar, text="▶ INICIAR ESCUTA", bg=COLOR_ACCENT, fg="white",
                                      font=("Sans", 10, "bold"), relief="flat", activebackground="#1E88E5",
                                      activeforeground="white", padx=14, pady=4, cursor="hand2", command=self._toggle_captura)
        self.btn_conectar.pack(side=tk.LEFT, padx=16)

        self.lbl_status_led = tk.Label(top_bar, text="● PARADO", bg=COLOR_CARD, fg="#E53935", font=("Sans", 10, "bold"))
        self.lbl_status_led.pack(side=tk.RIGHT, padx=14)

        self.lbl_taxa_pps = tk.Label(top_bar, text="Taxa: 0 pac/s", bg=COLOR_CARD, fg=COLOR_TEXT_SECONDARY, font=("Monospace", 9))
        self.lbl_taxa_pps.pack(side=tk.RIGHT, padx=10)

        # 2. ÁREA CENTRAL
        mid_pane = tk.Frame(self.root, bg=COLOR_BG)
        mid_pane.pack(fill=tk.BOTH, expand=True, padx=12, pady=6)

        # Radar
        f_radar = tk.Frame(mid_pane, bg=COLOR_CARD, highlightthickness=1, highlightbackground=COLOR_CARD_BORDER, width=440)
        f_radar.pack(side=tk.LEFT, fill=tk.BOTH, expand=False, padx=(0, 6))
        f_radar.pack_propagate(False)

        f_radar_head = tk.Frame(f_radar, bg=COLOR_CARD)
        f_radar_head.pack(fill=tk.X, padx=10, pady=(8, 2))
        tk.Label(f_radar_head, text="🧭 DIREÇÃO DO SOM (RADAR POLAR 360°)", bg=COLOR_CARD, fg=COLOR_TEXT_PRIMARY,
                 font=("Sans", 10, "bold")).pack(side=tk.LEFT)

        self.canvas_radar = tk.Canvas(f_radar, bg="#11151D", highlightthickness=0)
        self.canvas_radar.pack(fill=tk.BOTH, expand=True, padx=10, pady=6)

        self.f_ang_info = tk.Frame(f_radar, bg="#10131B", highlightthickness=1, highlightbackground=COLOR_CARD_BORDER)
        self.f_ang_info.pack(fill=tk.X, padx=10, pady=(2, 10))
        self.lbl_ang_valor = tk.Label(self.f_ang_info, text="0.0°", bg="#10131B", fg=COLOR_ACCENT,
                                      font=("Sans", 18, "bold"))
        self.lbl_ang_valor.pack(pady=(4, 0))
        self.lbl_ang_desc = tk.Label(self.f_ang_info, text="Aguardando som acima do ruído de fundo...",
                                     bg="#10131B", fg=COLOR_TEXT_SECONDARY, font=("Sans", 8))
        self.lbl_ang_desc.pack()
        self.lbl_tdoa_det = tk.Label(self.f_ang_info, text="Δt12: 0 µs | Δt13: 0 µs | Δt23: 0 µs",
                                     bg="#10131B", fg="#5C687A", font=("Monospace", 8))
        self.lbl_tdoa_det.pack(pady=(0, 4))

        # Osciloscópio
        f_osc = tk.Frame(mid_pane, bg=COLOR_CARD, highlightthickness=1, highlightbackground=COLOR_CARD_BORDER)
        f_osc.pack(side=tk.RIGHT, fill=tk.BOTH, expand=True, padx=(6, 0))

        f_osc_head = tk.Frame(f_osc, bg=COLOR_CARD)
        f_osc_head.pack(fill=tk.X, padx=10, pady=(8, 2))
        tk.Label(f_osc_head, text="📈 FORMAS DE ONDA EM TEMPO REAL", bg=COLOR_CARD, fg=COLOR_TEXT_PRIMARY,
                 font=("Sans", 10, "bold")).pack(side=tk.LEFT)

        tk.Checkbutton(f_osc_head, text="M1 (Topo)", variable=self.vis_m1, bg=COLOR_CARD, fg=COLOR_M1,
                       selectcolor="#1F2430", activebackground=COLOR_CARD, activeforeground=COLOR_M1,
                       font=("Sans", 9, "bold")).pack(side=tk.LEFT, padx=(18, 4))
        tk.Checkbutton(f_osc_head, text="M2 (Direita)", variable=self.vis_m2, bg=COLOR_CARD, fg=COLOR_M2,
                       selectcolor="#1F2430", activebackground=COLOR_CARD, activeforeground=COLOR_M2,
                       font=("Sans", 9, "bold")).pack(side=tk.LEFT, padx=4)
        tk.Checkbutton(f_osc_head, text="M3 (Esquerda)", variable=self.vis_m3, bg=COLOR_CARD, fg=COLOR_M3,
                       selectcolor="#1F2430", activebackground=COLOR_CARD, activeforeground=COLOR_M3,
                       font=("Sans", 9, "bold")).pack(side=tk.LEFT, padx=4)

        tk.Label(f_osc_head, text="Ganho:", bg=COLOR_CARD, fg=COLOR_TEXT_SECONDARY, font=("Sans", 9)).pack(side=tk.RIGHT, padx=(6, 2))
        cb_escala = ttk.Combobox(f_osc_head, textvariable=self.escala_onda, values=[0.25, 0.5, 1.0, 2.0, 4.0, 8.0],
                                 width=5, state="readonly")
        cb_escala.current(2)
        cb_escala.pack(side=tk.RIGHT, padx=4)

        self.canvas_osc = tk.Canvas(f_osc, bg="#0B0E14", highlightthickness=0)
        self.canvas_osc.pack(fill=tk.BOTH, expand=True, padx=10, pady=10)

        # 3. DIAGNÓSTICO DOS MICROFONES
        f_vu_box = tk.Frame(self.root, bg=COLOR_CARD, highlightthickness=1, highlightbackground=COLOR_CARD_BORDER)
        f_vu_box.pack(fill=tk.X, padx=12, pady=6)

        self.cards_mics = {}
        info_mics = [
            ("M1", "MICROFONE 1 (TOPO / NORTE)", "DATA_A [Esq / L-R: GND]", COLOR_M1),
            ("M2", "MICROFONE 2 (DIREITA / LESTE)", "DATA_A [Dir / L-R: 3V3]", COLOR_M2),
            ("M3", "MICROFONE 3 (ESQUERDA / OESTE)", "DATA_B [Esq / L-R: GND]", COLOR_M3)
        ]

        for chave, nome, trilha, cor in info_mics:
            f_col = tk.Frame(f_vu_box, bg="#141720", highlightthickness=1, highlightbackground="#222836")
            f_col.pack(side=tk.LEFT, fill=tk.BOTH, expand=True, padx=8, pady=8)

            f_h = tk.Frame(f_col, bg="#141720")
            f_h.pack(fill=tk.X, padx=8, pady=(6, 2))
            tk.Label(f_h, text=nome, bg="#141720", fg=cor, font=("Sans", 9, "bold")).pack(side=tk.LEFT)
            badge = tk.Label(f_h, text="MUDO", bg="#3B1818", fg="#FF5252", font=("Sans", 8, "bold"), padx=6, pady=1)
            badge.pack(side=tk.RIGHT)

            tk.Label(f_col, text=trilha, bg="#141720", fg=COLOR_TEXT_SECONDARY, font=("Monospace", 7)).pack(anchor="w", padx=8)

            cv_vu = tk.Canvas(f_col, bg="#0E1117", height=14, highlightthickness=0)
            cv_vu.pack(fill=tk.X, padx=8, pady=(4, 2))

            lbl_num = tk.Label(f_col, text="RMS: 0  |  Pico: 0  |  -90.0 dBFS", bg="#141720",
                               fg=COLOR_TEXT_SECONDARY, font=("Monospace", 8))
            lbl_num.pack(padx=8, pady=(2, 6))

            self.cards_mics[chave] = {
                "badge": badge,
                "canvas": cv_vu,
                "label": lbl_num,
                "cor": cor,
                "ultimo_estado_ok": None
            }

        # 4. CONTROLE DE ÁUDIO E GRAVAÇÃO
        bot_bar = tk.Frame(self.root, bg=COLOR_CARD, highlightthickness=1, highlightbackground=COLOR_CARD_BORDER)
        bot_bar.pack(fill=tk.X, padx=12, pady=(6, 12))

        tk.Label(bot_bar, text="🔊 Escutar ao vivo no PC:", bg=COLOR_CARD, fg=COLOR_TEXT_SECONDARY, font=("Sans", 9)).pack(side=tk.LEFT, padx=(12, 4), pady=8)
        self.var_escuta_gui = tk.StringVar(value="Mudo (Silencioso)")
        cb_som = ttk.Combobox(bot_bar, textvariable=self.var_escuta_gui,
                              values=["Mudo (Silencioso)", "M1 (Topo)", "M2 (Direita)", "M3 (Esquerda)", "Estéreo (M1+M2)"],
                              state="readonly", width=18)
        cb_som.current(0)
        cb_som.pack(side=tk.LEFT, padx=4)
        cb_som.bind("<<ComboboxSelected>>", self._on_muda_escuta)

        self.btn_gravar = tk.Button(bot_bar, text="⏺ GRAVAR .WAV", bg="#D32F2F", fg="white",
                                    font=("Sans", 9, "bold"), relief="flat", activebackground="#B71C1C",
                                    activeforeground="white", padx=12, pady=3, cursor="hand2", command=self._toggle_gravacao)
        self.btn_gravar.pack(side=tk.LEFT, padx=18)

        self.lbl_tempo_grav = tk.Label(bot_bar, text="", bg=COLOR_CARD, fg="#FF5252", font=("Monospace", 9, "bold"))
        self.lbl_tempo_grav.pack(side=tk.LEFT, padx=4)

        btn_abrir_pasta = tk.Button(bot_bar, text="📁 Abrir Pasta das Gravações", bg="#202634", fg=COLOR_TEXT_PRIMARY,
                                    font=("Sans", 8), relief="flat", padx=8, pady=3, command=self._abrir_pasta_gravacoes)
        btn_abrir_pasta.pack(side=tk.RIGHT, padx=12)

    def _on_troca_modo(self, event=None):
        modo = self.var_modo_con.get()
        if "UDP" in modo:
            self.lbl_param.config(text="Porta UDP:")
            self.var_param.set("5005")
        else:
            self.lbl_param.config(text="Porta Serial:")
            portas = sorted(glob.glob("/dev/ttyACM*") + glob.glob("/dev/ttyUSB*"))
            self.var_param.set(portas[0] if portas else "/dev/ttyACM0")

    def _toggle_captura(self):
        if not self.rodando:
            self._iniciar_captura()
        else:
            self._parar_captura()

    def _iniciar_captura(self):
        self.rodando = True
        self.btn_conectar.config(text="⏹ PARAR ESCUTA", bg="#C62828", activebackground="#B71C1C")
        self.lbl_status_led.config(text="● CONECTANDO...", fg="#FFB300")
        self.pacotes_total = 0
        self.t_inicio_taxa = time.time()
        self.pacotes_ult_seg = 0

        modo = self.var_modo_con.get()
        param = self.var_param.get().strip()
        usar_udp = "UDP" in modo

        self.thread_leitura = threading.Thread(target=self._worker_leitura, args=(usar_udp, param), daemon=True)
        self.thread_leitura.start()

    def _parar_captura(self):
        self.rodando = False
        self.audio_player.resetar()
        if self.gravando:
            self._toggle_gravacao()
        self.btn_conectar.config(text="▶ INICIAR ESCUTA", bg=COLOR_ACCENT, activebackground="#1E88E5")
        self.lbl_status_led.config(text="● PARADO", fg="#E53935")
        self.lbl_taxa_pps.config(text="Taxa: 0 pac/s")

    def _on_muda_escuta(self, event=None):
        sel = self.var_escuta_gui.get()
        if "Mudo" in sel:
            self.modo_som_ativo = "mudo"
            self.audio_player.resetar()
        elif "M1" in sel:
            self.modo_som_ativo = "m1"
        elif "M2" in sel:
            self.modo_som_ativo = "m2"
        elif "M3" in sel:
            self.modo_som_ativo = "m3"
        elif "Estéreo" in sel:
            self.modo_som_ativo = "stereo"

    def _toggle_gravacao(self):
        if not self.gravando:
            self.gravando = True
            self.wav_m1.clear()
            self.wav_m2.clear()
            self.wav_m3.clear()
            self.tempo_gravacao_inicio = time.time()
            self.btn_gravar.config(text="⏹ PARAR GRAVAÇÃO", bg="#FF6D00")
        else:
            self.gravando = False
            self.btn_gravar.config(text="⏺ GRAVAR .WAV", bg="#D32F2F")
            self.lbl_tempo_grav.config(text="")
            self._salvar_arquivos_wav()

    def _salvar_arquivos_wav(self):
        if not self.wav_m1:
            return
        out_dir = os.path.dirname(os.path.abspath(__file__))
        ts = time.strftime("%Y%m%d_%H%M%S")
        m1_arr = np.concatenate(self.wav_m1).astype(np.int16)
        m2_arr = np.concatenate(self.wav_m2).astype(np.int16)
        m3_arr = np.concatenate(self.wav_m3).astype(np.int16)

        arquivos = [
            (f"gravacao_{ts}_M1_topo.wav", m1_arr),
            (f"gravacao_{ts}_M2_direita.wav", m2_arr),
            (f"gravacao_{ts}_M3_esquerda.wav", m3_arr),
        ]
        for nome, dados in arquivos:
            caminho = os.path.join(out_dir, nome)
            with wave.open(caminho, "wb") as wf:
                wf.setnchannels(1)
                wf.setsampwidth(2)
                wf.setframerate(self.sample_rate)
                wf.writeframes(dados.tobytes())
        dur = len(m1_arr) / float(self.sample_rate)
        messagebox.showinfo("Gravação Salva", f"3 gravações .WAV salvas em:\n{out_dir}\nDuração: {dur:.1f}s")

    def _abrir_pasta_gravacoes(self):
        out_dir = os.path.dirname(os.path.abspath(__file__))
        if shutil.which("xdg-open"):
            subprocess.Popen(["xdg-open", out_dir])

    def _worker_leitura(self, usar_udp, param):
        ser = None
        sock = None
        try:
            if usar_udp:
                porta = int(param) if param.isdigit() else 5005
                sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
                # Aumenta buffer do socket para 512KB para evitar descarte sob carga
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 524288)
                sock.bind(("0.0.0.0", porta))
                sock.settimeout(1.0)
            else:
                porta_ser = param if param else "/dev/ttyACM0"
                try:
                    import serial
                    ser = serial.Serial(porta_ser, 921600, timeout=1.0)
                except ImportError:
                    ser = LinuxSerialNativa(porta_ser, 921600, timeout=1.0)
                time.sleep(0.3)
                ser.write(b"B")

            while self.rodando:
                if usar_udp:
                    try:
                        raw, addr = sock.recvfrom(2048)
                        self.ip_origem = addr[0]
                    except socket.timeout:
                        continue
                    if len(raw) < HEADER_SIZE or raw[:4] != MAGIC:
                        continue
                    magic, seq, sr, n_samp = struct.unpack("<4sIIH", raw[:HEADER_SIZE])
                    esperado = HEADER_SIZE + n_samp * 3 * 2
                    if len(raw) != esperado:
                        continue
                    pcm_bytes = raw[HEADER_SIZE:]
                else:
                    raw_magic = ser.read(1)
                    if not raw_magic or raw_magic != b"D":
                        continue
                    rest_m = ser.read(3)
                    if rest_m != b"ET3":
                        continue
                    hdr_rest = ser.read(HEADER_SIZE - 4)
                    if len(hdr_rest) < (HEADER_SIZE - 4):
                        continue
                    seq, sr, n_samp = struct.unpack("<IIH", hdr_rest)
                    pcm_len = n_samp * 3 * 2
                    pcm_bytes = ser.read(pcm_len)
                    if len(pcm_bytes) < pcm_len:
                        continue
                    self.ip_origem = "USB Serial"

                if sr != self.sample_rate:
                    novo_buf_len = max(512, int(round(sr * 0.032)))
                    novo_tdoa_len = max(256, int(round(sr * 0.018)))
                    with self.lock:
                        self.sample_rate = sr
                        self.buffer_len = novo_buf_len
                        self.buf_m1 = deque(list(self.buf_m1)[-novo_buf_len:], maxlen=novo_buf_len)
                        self.buf_m2 = deque(list(self.buf_m2)[-novo_buf_len:], maxlen=novo_buf_len)
                        self.buf_m3 = deque(list(self.buf_m3)[-novo_buf_len:], maxlen=novo_buf_len)
                    self.tdoa_hist_m1 = deque(maxlen=novo_tdoa_len)
                    self.tdoa_hist_m2 = deque(maxlen=novo_tdoa_len)
                    self.tdoa_hist_m3 = deque(maxlen=novo_tdoa_len)

                pcm = np.frombuffer(pcm_bytes, dtype=np.int16).reshape((n_samp, 3))
                m1_blk = pcm[:, 0]
                m2_blk = pcm[:, 1]
                m3_blk = pcm[:, 2]

                # Métricas rápidas
                rms1 = float(np.sqrt(np.mean(m1_blk.astype(np.float64) ** 2)))
                rms2 = float(np.sqrt(np.mean(m2_blk.astype(np.float64) ** 2)))
                rms3 = float(np.sqrt(np.mean(m3_blk.astype(np.float64) ** 2)))

                pk1 = int(np.max(np.abs(m1_blk)))
                pk2 = int(np.max(np.abs(m2_blk)))
                pk3 = int(np.max(np.abs(m3_blk)))

                # Enfileira áudio no AudioPlayer sem NUNCA bloquear
                modo_som = self.modo_som_ativo
                if modo_som != "mudo":
                    if modo_som == "m1":
                        self.audio_player.enviar_pcm(m1_blk.tobytes(), num_canais=1, sample_rate=sr)
                    elif modo_som == "m2":
                        self.audio_player.enviar_pcm(m2_blk.tobytes(), num_canais=1, sample_rate=sr)
                    elif modo_som == "m3":
                        self.audio_player.enviar_pcm(m3_blk.tobytes(), num_canais=1, sample_rate=sr)
                    elif modo_som == "stereo":
                        st = np.column_stack((m1_blk, m2_blk)).astype(np.int16)
                        self.audio_player.enviar_pcm(st.tobytes(), num_canais=2, sample_rate=sr)

                # Acumula histórico para TDOA (~18 ms proporcionais ao sample_rate)
                self.tdoa_hist_m1.extend(m1_blk)
                self.tdoa_hist_m2.extend(m2_blk)
                self.tdoa_hist_m3.extend(m3_blk)

                # Throttle de TDOA: no máximo a cada 65ms (~15 Hz) para poupar CPU
                agora = time.time()
                max_rms = max(rms1, rms2, rms3)
                min_tdoa_samples = max(256, int(round(sr * 0.016)))
                if max_rms > 100 and (agora - self.ultimo_calculo_tdoa) >= 0.065:
                    if len(self.tdoa_hist_m1) >= min_tdoa_samples:
                        self.ultimo_calculo_tdoa = agora
                        s1 = np.array(self.tdoa_hist_m1, dtype=np.float64)
                        s2 = np.array(self.tdoa_hist_m2, dtype=np.float64)
                        s3 = np.array(self.tdoa_hist_m3, dtype=np.float64)
                        ang, t12, t13, t23 = estimar_direcao(s1, s2, s3, fs=sr)
                        with self.lock:
                            self.ang_som = ang
                            self.t12_us, self.t13_us, self.t23_us = t12, t13, t23
                            self.ultimo_evento_som = agora

                # Atualiza buffers de exibição
                with self.lock:
                    self.buf_m1.extend(m1_blk)
                    self.buf_m2.extend(m2_blk)
                    self.buf_m3.extend(m3_blk)
                    self.rms_m1, self.pk_m1 = rms1, pk1
                    self.rms_m2, self.pk_m2 = rms2, pk2
                    self.rms_m3, self.pk_m3 = rms3, pk3
                    self.pacotes_total += 1
                    self.pacotes_ult_seg += 1

                # Gravação em WAV
                if self.gravando:
                    self.wav_m1.append(m1_blk.copy())
                    self.wav_m2.append(m2_blk.copy())
                    self.wav_m3.append(m3_blk.copy())

        except Exception as e:
            print("Exceção na leitura:", e)
        finally:
            if ser:
                try:
                    ser.write(b"T")
                    ser.close()
                except Exception:
                    pass
            if sock:
                try:
                    sock.close()
                except Exception:
                    pass

    def _atualizar_interface(self):
        """Loop de renderização a ~30 FPS com proteção à prova de falhas."""
        try:
            with self.lock:
                # Decimação leve de 2x para desenho super-rápido no Canvas
                m1_data = list(self.buf_m1)[::2]
                m2_data = list(self.buf_m2)[::2]
                m3_data = list(self.buf_m3)[::2]
                rms1, pk1 = self.rms_m1, self.pk_m1
                rms2, pk2 = self.rms_m2, self.pk_m2
                rms3, pk3 = self.rms_m3, self.pk_m3
                ang = self.ang_som
                t12, t13, t23 = self.t12_us, self.t13_us, self.t23_us
                t_evt = self.ultimo_evento_som
                total_pac = self.pacotes_total

            agora = time.time()

            # 1. Taxa de pacotes
            if agora - self.t_inicio_taxa >= 1.0:
                self.taxa_pps = self.pacotes_ult_seg / (agora - self.t_inicio_taxa)
                self.pacotes_ult_seg = 0
                self.t_inicio_taxa = agora
                if self.rodando and total_pac > 0:
                    self.lbl_status_led.config(text=f"● CONECTADO ({self.ip_origem})", fg=COLOR_SUCCESS)
                    self.lbl_taxa_pps.config(text=f"Taxa: {self.taxa_pps:.0f} pac/s ({self.sample_rate} Hz)")
                elif self.rodando:
                    self.lbl_status_led.config(text="● AGUARDANDO DADOS...", fg="#FFB300")

            if self.gravando:
                dt = agora - self.tempo_gravacao_inicio
                self.lbl_tempo_grav.config(text=f"Gravando: {int(dt//60):02d}:{int(dt%60):02d}")

            # 2. Desenho do Osciloscópio (sempre suave)
            self._desenhar_osciloscopio(m1_data, m2_data, m3_data)

            # 3. Desenho do Radar
            self._desenhar_radar(ang, t12, t13, t23, agora - t_evt)

            # 4. VU Meters e Diagnóstico
            # Throttle na atualização de textos para 10 Hz (evita sobrecarga no X11)
            atualizar_textos = (agora - self.ultimo_update_labels) >= 0.1
            if atualizar_textos:
                self.ultimo_update_labels = agora

            self._atualizar_card_mic("M1", rms1, pk1, atualizar_texto=atualizar_textos)
            self._atualizar_card_mic("M2", rms2, pk2, atualizar_texto=atualizar_textos)
            self._atualizar_card_mic("M3", rms3, pk3, atualizar_texto=atualizar_textos)

        except Exception as e:
            print("Erro protegido no loop de interface:", e)
        finally:
            # Garante que o loop NUNCA MORRA
            self.root.after(33, self._atualizar_interface)

    def _desenhar_osciloscopio(self, m1, m2, m3):
        cv = self.canvas_osc
        w = cv.winfo_width()
        h = cv.winfo_height()
        if w < 50 or h < 50:
            return

        cv.delete("all")

        # Grade
        cv.create_line(0, h / 2, w, h / 2, fill="#1D2432", width=1)
        cv.create_line(0, h / 4, w, h / 4, fill="#141822", dash=(2, 4))
        cv.create_line(0, 3 * h / 4, w, 3 * h / 4, fill="#141822", dash=(2, 4))

        n_pts = len(m1)
        if n_pts < 2:
            return

        escala = self.escala_onda.get()
        fator_y = (h / 2.0) * (escala / 32768.0)
        cy = h / 2.0

        canais = []
        if self.vis_m1.get():
            canais.append((m1, COLOR_M1))
        if self.vis_m2.get():
            canais.append((m2, COLOR_M2))
        if self.vis_m3.get():
            canais.append((m3, COLOR_M3))

        step_x = w / float(n_pts - 1)
        for dados, cor in canais:
            coords = []
            for i, val in enumerate(dados):
                x = i * step_x
                y = cy - (val * fator_y)
                # Clamp rígido dentro do canvas
                y = max(2.0, min(float(h - 2), y))
                coords.extend([x, y])
            if len(coords) >= 4:
                # Linha limpa e rápida (joinstyle='miter' é muito mais leve que 'round')
                cv.create_line(*coords, fill=cor, width=2, joinstyle="miter")

    def _desenhar_radar(self, angulo, t12, t13, t23, idade_evento):
        cv = self.canvas_radar
        w = cv.winfo_width()
        h = cv.winfo_height()
        if w < 50 or h < 50:
            return

        cv.delete("all")
        cx, cy = w / 2.0, h / 2.0
        raio = min(cx, cy) - 24

        for r_pct in [0.25, 0.5, 0.75, 1.0]:
            r = raio * r_pct
            cv.create_oval(cx - r, cy - r, cx + r, cy + r, outline="#1E2638", width=1)

        cv.create_line(cx - raio, cy, cx + raio, cy, fill="#1E2638", width=1)
        cv.create_line(cx, cy - raio, cx, cy + raio, fill="#1E2638", width=1)

        cv.create_text(cx, cy - raio - 10, text="M1 (0° Topo)", fill=COLOR_M1, font=("Sans", 8, "bold"))
        cv.create_text(cx + raio + 14, cy, text="+90° (Dir)", fill=COLOR_TEXT_SECONDARY, font=("Sans", 7))
        cv.create_text(cx, cy + raio + 10, text="180° (Base)", fill=COLOR_TEXT_SECONDARY, font=("Sans", 7))
        cv.create_text(cx - raio - 14, cy, text="-90° (Esq)", fill=COLOR_TEXT_SECONDARY, font=("Sans", 7))

        # Triângulo PCB
        r_pcb = raio * 0.55
        p1 = (cx, cy - r_pcb)
        ang_m2 = math.radians(120 - 90)  # +120° (Direita)
        p2 = (cx + r_pcb * math.cos(ang_m2), cy + r_pcb * math.sin(ang_m2))
        ang_m3 = math.radians(240 - 90)  # -120° (Esquerda)
        p3 = (cx + r_pcb * math.cos(ang_m3), cy + r_pcb * math.sin(ang_m3))

        cv.create_polygon(p1[0], p1[1], p2[0], p2[1], p3[0], p3[1], outline="#2B364D", fill="#141A24", width=1)
        cv.create_oval(p1[0]-5, p1[1]-5, p1[0]+5, p1[1]+5, fill=COLOR_M1, outline="white")
        cv.create_oval(p2[0]-5, p2[1]-5, p2[0]+5, p2[1]+5, fill=COLOR_M2, outline="white")
        cv.create_oval(p3[0]-5, p3[1]-5, p3[0]+5, p3[1]+5, fill=COLOR_M3, outline="white")

        cv.create_text(p1[0], p1[1] + 12, text="M1", fill=COLOR_M1, font=("Sans", 7, "bold"))
        cv.create_text(p2[0] + 14, p2[1], text="M2", fill=COLOR_M2, font=("Sans", 7, "bold"))
        cv.create_text(p3[0] - 14, p3[1], text="M3", fill=COLOR_M3, font=("Sans", 7, "bold"))

        # Feixe de som com validação anti-NaN
        if math.isnan(angulo) or math.isinf(angulo):
            angulo = 0.0

        rad = math.radians(angulo - 90.0)
        p_x = cx + raio * math.cos(rad)
        p_y = cy + raio * math.sin(rad)

        ativo = idade_evento < 1.2
        cor_feixe = COLOR_ACCENT if ativo else "#2C394F"
        larg_feixe = 3 if ativo else 1

        cv.create_line(cx, cy, p_x, p_y, fill=cor_feixe, width=larg_feixe)
        if ativo:
            cv.create_oval(p_x - 6, p_y - 6, p_x + 6, p_y + 6, fill="#00E5FF", outline="white", width=2)
            self.lbl_ang_valor.config(text=f"{angulo:+5.1f}°", fg="#00E5FF")
            if -22.5 <= angulo <= 22.5:
                quad = "Topo / Frente (M1)"
            elif 22.5 < angulo <= 67.5:
                quad = "Frente-Direita"
            elif 67.5 < angulo <= 112.5:
                quad = "Direita (M2)"
            elif 112.5 < angulo <= 157.5:
                quad = "Trás-Direita"
            elif -67.5 <= angulo < -22.5:
                quad = "Frente-Esquerda"
            elif -112.5 <= angulo < -67.5:
                quad = "Esquerda (M3)"
            elif -157.5 <= angulo < -112.5:
                quad = "Trás-Esquerda"
            else:
                quad = "Base / Atrás"
            self.lbl_ang_desc.config(text=f"Origem estimada: {quad}", fg=COLOR_TEXT_PRIMARY)
            self.lbl_tdoa_det.config(text=f"Δt12: {t12:+.0f}µs | Δt13: {t13:+.0f}µs | Δt23: {t23:+.0f}µs")
        else:
            self.lbl_ang_valor.config(text=f"{angulo:+5.1f}°", fg="#5C687A")
            self.lbl_ang_desc.config(text="Aguardando som / palma acima do ruído de fundo...", fg=COLOR_TEXT_SECONDARY)

    def _atualizar_card_mic(self, chave, rms, pk, atualizar_texto=True):
        card = self.cards_mics[chave]
        cv = card["canvas"]
        lbl = card["label"]
        badge = card["badge"]
        cor_base = card["cor"]

        w = cv.winfo_width()
        h = cv.winfo_height()
        if w < 10:
            return

        cv.delete("all")

        # dBFS com proteção de limite
        db = 20.0 * math.log10(max(1e-4, rms / 32768.0))
        frac = min(1.0, max(0.0, (db + 65.0) / 60.0))
        w_fill = int(frac * w)

        if w_fill > 0:
            cv.create_rectangle(0, 0, w_fill, h, fill=cor_base, outline="")

        pk_frac = min(1.0, max(0.0, abs(pk) / 32768.0))
        pk_x = int(pk_frac * w)
        if pk_x > 0:
            cv.create_line(pk_x, 0, pk_x, h, fill="white", width=2)

        if atualizar_texto:
            lbl.config(text=f"RMS: {rms:5.0f}  |  Pico: {abs(pk):5d}  |  {db:5.1f} dBFS")
            esta_ok = (abs(pk) > 12)
            if card["ultimo_estado_ok"] != esta_ok:
                card["ultimo_estado_ok"] = esta_ok
                if esta_ok:
                    badge.config(text="✓ OK (CAPTANDO)", bg="#123B22", fg=COLOR_SUCCESS)
                else:
                    badge.config(text="⚠ MUDO (VERIFICAR SOLDA)", bg="#3B1818", fg="#FF5252")

    def _on_fechar(self):
        self._parar_captura()
        self.audio_player.parar()
        self.root.destroy()


def main():
    root = tk.Tk()
    app = GUIApp(root)
    root.mainloop()


if __name__ == "__main__":
    main()
