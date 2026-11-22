#!/usr/bin/env python3
"""
===============================================================================
SERVIDOR DE TESTE, ESCUTA AO VIVO E GRAVAÇÃO — DETECTOR ACÚSTICO (PC LINUX)
===============================================================================
Recebe o áudio simultâneo dos 3 microfones INMP441 (M1 Topo, M2 Direita, M3 Esquerda)
enviado pelo ESP32-S3 via Cabo USB Serial ou via Wi-Fi UDP.

Funcionalidades:
  1. Painel ao vivo no terminal (VU Meter em barras, RMS, Pico e dBFS)
  2. Diagnóstico automático de solda de cada microfone (detecta se algum está mudo)
  3. Escuta ao vivo nas caixas de som/fone deste PC Linux (via pipe para aplay/paplay)
  4. Gravação automática em arquivos .WAV separados (M1, M2, M3) ao encerrar (Ctrl+C)
  5. Cálculo de Direção do Som (TDOA / GCC-PHAT entre M1, M2 e M3)

Exemplos de uso neste PC:
  - Testar via Cabo USB (detecta a porta automaticamente):
      python3 servidor_pc/servidor_teste_detector.py --usb auto

  - Testar via Cabo USB e ESCUTAR ao vivo o Microfone 1 nas caixas de som:
      python3 servidor_pc/servidor_teste_detector.py --usb auto --escutar 1

  - Testar via Wi-Fi UDP (porta 5005) e escutar M1 (Esq) + M2 (Dir) em estéreo:
      python3 servidor_pc/servidor_teste_detector.py --udp --escutar stereo
===============================================================================
"""

import os
import sys
import glob
import time
import math
import wave
import struct
import socket
import shutil
import argparse
import subprocess
import numpy as np

MAGIC = b"DET3"
HEADER_SIZE = 14          # 4 (magic) + 4 (seq) + 4 (sample_rate) + 2 (num_samples)
BLOCK_SAMPLES = 128
PCM_BYTES = BLOCK_SAMPLES * 3 * 2  # 128 amostras * 3 canais * 2 bytes (int16) = 768 bytes
PACKET_SIZE = HEADER_SIZE + PCM_BYTES  # 782 bytes (abaixo do limite de 1460 bytes do WiFiUDP)

# Coordenadas físicas dos 3 microfones na placa Detector.kicad_pcb (em metros)
POS_M1 = np.array([0.0823, 0.0262])  # Topo (Norte)
POS_M2 = np.array([0.1423, 0.1301])  # Direita (Leste)
POS_M3 = np.array([0.0211, 0.1317])  # Esquerda (Oeste)
SOUND_SPEED = 343.0                  # m/s

def gcc_phat(sig, refsig, fs=16000, max_tau=None, interp=16):
    """Calcula o atraso de tempo (TDOA) entre dois microfones via GCC-PHAT."""
    n = sig.shape[0] + refsig.shape[0]
    SIG = np.fft.rfft(sig, n=n)
    REFSIG = np.fft.rfft(refsig, n=n)
    R = SIG * np.conj(REFSIG)
    denom = np.abs(R)
    denom[denom < 1e-12] = 1e-12
    cc = np.fft.irfft(R / denom, n=(interp * n))
    max_shift = int(interp * n / 2)
    if max_tau:
        max_shift = np.minimum(int(interp * fs * max_tau), max_shift)
    cc = np.concatenate((cc[-max_shift:], cc[:max_shift + 1]))
    shift = np.argmax(np.abs(cc)) - max_shift
    tau = shift / float(interp * fs)
    return tau

def estimar_direcao_graus(m1, m2, m3, fs=16000):
    """Estima o ângulo de origem do som (0° = Topo/M1, +90° = Direita/M2, -90° = Esquerda/M3)."""
    tau_12 = gcc_phat(m1, m2, fs=fs, max_tau=0.0005)
    tau_13 = gcc_phat(m1, m3, fs=fs, max_tau=0.0005)
    tau_23 = gcc_phat(m2, m3, fs=fs, max_tau=0.0005)

    # Vetores entre pares de microfones
    A = np.array([
        POS_M1 - POS_M2,
        POS_M1 - POS_M3,
        POS_M2 - POS_M3
    ])
    b = SOUND_SPEED * np.array([tau_12, tau_13, tau_23])
    # Direção unitária via mínimos quadrados
    u, _, _, _ = np.linalg.lstsq(A, b, rcond=None)
    # Na placa, Y cresce para o Sul; invertemos Y para que Norte seja +Y
    dx, dy = -u[0], u[1]
    ang = math.degrees(math.atan2(dx, dy))
    return ang, tau_12 * 1e6, tau_13 * 1e6, tau_23 * 1e6

def barra_vu(rms, max_rms=8000.0, largura=28):
    if rms <= 1.0:
        db = -90.0
    else:
        db = 20.0 * math.log10(rms / 32768.0)
    frac = min(1.0, max(0.0, (db + 65.0) / 55.0))
    cheios = int(frac * largura)
    barra = "█" * cheios + "░" * (largura - cheios)
    return barra, db

def iniciar_player_audio(modo_escuta, sample_rate=16000):
    """Abre um subprocesso aplay (ALSA/PipeWire no Linux) para tocar o áudio ao vivo."""
    if not modo_escuta:
        return None
    if not shutil.which("aplay"):
        print("[AVISO] 'aplay' não encontrado para escuta ao vivo; apenas gravando WAV.")
        return None
    canais = 2 if modo_escuta == "stereo" else 1
    cmd = [
        "aplay", "-q",
        "-f", "S16_LE",
        "-c", str(canais),
        "-r", str(sample_rate),
        "-t", "raw",
        "--buffer-time=450000",
        "--period-time=40000"
    ]
    try:
        return subprocess.Popen(cmd, stdin=subprocess.PIPE, bufsize=0)
    except Exception as e:
        print(f"[AVISO] Falha ao iniciar aplay: {e}")
        return None

def encontrar_porta_usb():
    portas = sorted(glob.glob("/dev/ttyACM*") + glob.glob("/dev/ttyUSB*"))
    return portas[0] if portas else None

class LinuxSerialNativa:
    """Implementação serial nativa em Linux (termios/select) sem depender de pyserial."""

    def __init__(self, porta, baud=921600, timeout=2.0):
        import select
        import termios
        import tty

        self._select = select
        self.timeout = timeout
        self.fd = os.open(porta, os.O_RDWR | os.O_NOCTTY | os.O_NONBLOCK)
        try:
            tty.setraw(self.fd)
            attrs = termios.tcgetattr(self.fd)
            baud_const = getattr(termios, f"B{baud}", None)
            if baud_const is not None:
                attrs[4] = baud_const  # ispeed
                attrs[5] = baud_const  # ospeed
            attrs[2] |= termios.CLOCAL | termios.CREAD
            attrs[6][termios.VMIN] = 0
            attrs[6][termios.VTIME] = 0
            termios.tcsetattr(self.fd, termios.TCSANOW, attrs)
        except Exception:
            os.close(self.fd)
            raise

    def read(self, size=1):
        if size <= 0:
            return b""
        buf = bytearray()
        deadline = time.monotonic() + self.timeout if self.timeout is not None else None
        while len(buf) < size:
            wait = None if deadline is None else max(0.0, deadline - time.monotonic())
            rlist, _, _ = self._select.select([self.fd], [], [], wait)
            if not rlist:
                break
            chunk = os.read(self.fd, size - len(buf))
            if not chunk:
                break
            buf.extend(chunk)
        return bytes(buf)

    def write(self, data):
        if isinstance(data, str):
            data = data.encode("utf-8")
        total = 0
        while total < len(data):
            _, wlist, _ = self._select.select([], [self.fd], [], self.timeout)
            if not wlist:
                break
            total += os.write(self.fd, data[total:])
        return total

    def close(self):
        if self.fd is not None:
            os.close(self.fd)
            self.fd = None


def ler_exato_serial(ser, n):
    buf = bytearray()
    while len(buf) < n:
        chunk = ser.read(n - len(buf))
        if not chunk:
            return None
        buf.extend(chunk)
    return bytes(buf)

def sincronizar_pacote_serial(ser):
    """Procura a sequência mágica 'DET3' no fluxo serial e retorna o pacote completo."""
    janela = bytearray()
    while True:
        b = ser.read(1)
        if not b:
            return None
        janela += b
        if len(janela) > 4:
            janela.pop(0)
        if bytes(janela) == MAGIC:
            header_resto = ler_exato_serial(ser, HEADER_SIZE - 4)
            if header_resto is None:
                return None
            _, _, n_samp = struct.unpack("<IIH", header_resto)
            dados_pcm = ler_exato_serial(ser, n_samp * 6)
            if dados_pcm is None:
                return None
            return MAGIC + header_resto + dados_pcm

def salvar_wavs(historico_m1, historico_m2, historico_m3, sample_rate=16000):
    if not historico_m1:
        return
    out_dir = os.path.dirname(os.path.abspath(__file__))
    m1_all = np.concatenate(historico_m1).astype(np.int16)
    m2_all = np.concatenate(historico_m2).astype(np.int16)
    m3_all = np.concatenate(historico_m3).astype(np.int16)

    arquivos = [
        ("gravacao_M1_topo.wav", m1_all),
        ("gravacao_M2_direita.wav", m2_all),
        ("gravacao_M3_esquerda.wav", m3_all),
    ]
    print("\n=======================================================")
    print("  SALVANDO GRAVAÇÕES DE ÁUDIO (.WAV)")
    print("=======================================================")
    for nome, dados in arquivos:
        caminho = os.path.join(out_dir, nome)
        with wave.open(caminho, "wb") as wf:
            wf.setnchannels(1)
            wf.setsampwidth(2)
            wf.setframerate(sample_rate)
            wf.writeframes(dados.tobytes())
        dur = len(dados) / float(sample_rate)
        print(f"  ✓ Salvo: {caminho} ({dur:.1f} segundos)")

def main():
    parser = argparse.ArgumentParser(description="Servidor de Teste e Escuta do Detector Acústico (3x INMP441)")
    parser.add_argument("--usb", type=str, default=None,
                        help="Porta USB Serial (ex: /dev/ttyACM0, /dev/ttyUSB0 ou 'auto')")
    parser.add_argument("--baud", type=int, default=921600, help="Baud rate da USB Serial (padrão: 921600)")
    parser.add_argument("--udp", action="store_true", help="Escutar via Wi-Fi UDP na porta 5005")
    parser.add_argument("--porta", type=int, default=5005, help="Porta UDP (padrão: 5005)")
    parser.add_argument("--escutar", choices=["1", "2", "3", "stereo"], default=None,
                        help="Escutar ao vivo nas caixas de som deste PC: '1' (M1), '2' (M2), '3' (M3) ou 'stereo' (M1+M2)")
    parser.add_argument("--gui", action="store_true", help="Abrir a interface gráfica completa (GUI)")
    args = parser.parse_args()

    if args.gui:
        from gui_detector import main as launch_gui
        launch_gui()
        return

    # Se não especificou nem --usb nem --udp, tenta detectar USB automaticamente; se não achar, usa UDP
    usar_usb = False
    porta_usb = None
    if args.usb:
        usar_usb = True
        porta_usb = encontrar_porta_usb() if args.usb == "auto" else args.usb
        if not porta_usb:
            print("[ERRO] Nenhuma porta /dev/ttyACM* ou /dev/ttyUSB* encontrada! Conecte o ESP32 na USB.")
            sys.exit(1)
    elif not args.udp:
        porta_auto = encontrar_porta_usb()
        if porta_auto:
            usar_usb = True
            porta_usb = porta_auto

    player = None
    player_sr = None
    sample_rate_atual = 16000
    tdoa_sr = None
    from collections import deque
    tdoa_m1 = deque(maxlen=256)
    tdoa_m2 = deque(maxlen=256)
    tdoa_m3 = deque(maxlen=256)
    historico_m1, historico_m2, historico_m3 = [], [], []

    ser = None
    sock = None
    if usar_usb:
        print(f"Conectando via Cabo USB na porta {porta_usb} ({args.baud} baud)...")
        try:
            import serial
            ser = serial.Serial(porta_usb, args.baud, timeout=2.0)
        except ImportError:
            ser = LinuxSerialNativa(porta_usb, args.baud, timeout=2.0)
        time.sleep(0.5)
        # Envia comando 'B' para o ESP32 ativar o envio de pacotes binários completos pela USB
        ser.write(b"B")
        print("[OK] Comando 'B' enviado! Recebendo áudio dos 3 microfones via USB...")
    else:
        sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        sock.bind(("0.0.0.0", args.porta))
        sock.settimeout(2.0)
        print(f"Aguardando pacotes Wi-Fi UDP em 0.0.0.0:{args.porta}...")

    try:
        ultimo_print = 0.0
        pacotes_recebidos = 0
        while True:
            if usar_usb:
                raw = sincronizar_pacote_serial(ser)
                if raw is None:
                    print("Aguardando dados na porta USB... (Verifique se o código foi gravado no ESP32)")
                    ser.write(b"B")
                    continue
            else:
                try:
                    raw, addr = sock.recvfrom(2048)
                except socket.timeout:
                    print(f"Aguardando pacotes UDP na porta {args.porta}...")
                    continue
                if len(raw) < HEADER_SIZE or raw[:4] != MAGIC:
                    continue

            magic, seq, sr, n_samp = struct.unpack("<4sIIH", raw[:HEADER_SIZE])
            esperado = HEADER_SIZE + n_samp * 3 * 2
            if len(raw) != esperado:
                continue
            sample_rate_atual = sr
            if args.escutar and sr != player_sr:
                if player:
                    try:
                        if player.stdin:
                            player.stdin.close()
                        player.terminate()
                        player.wait(timeout=0.3)
                    except Exception:
                        pass
                player = iniciar_player_audio(args.escutar, sample_rate=sr)
                player_sr = sr
            if sr != tdoa_sr:
                tdoa_len = max(256, int(round(sr * 0.018)))
                tdoa_m1 = deque(maxlen=tdoa_len)
                tdoa_m2 = deque(maxlen=tdoa_len)
                tdoa_m3 = deque(maxlen=tdoa_len)
                tdoa_sr = sr
            pcm = np.frombuffer(raw[HEADER_SIZE:], dtype=np.int16).reshape((n_samp, 3))

            m1 = pcm[:, 0].astype(np.float64)
            m2 = pcm[:, 1].astype(np.float64)
            m3 = pcm[:, 2].astype(np.float64)

            tdoa_m1.extend(m1)
            tdoa_m2.extend(m2)
            tdoa_m3.extend(m3)

            historico_m1.append(pcm[:, 0].copy())
            historico_m2.append(pcm[:, 1].copy())
            historico_m3.append(pcm[:, 2].copy())
            pacotes_recebidos += 1

            # Reprodução ao vivo nas caixas de som do PC
            if player and player.stdin:
                try:
                    if args.escutar == "1":
                        player.stdin.write(pcm[:, 0].tobytes())
                    elif args.escutar == "2":
                        player.stdin.write(pcm[:, 1].tobytes())
                    elif args.escutar == "3":
                        player.stdin.write(pcm[:, 2].tobytes())
                    elif args.escutar == "stereo":
                        st = np.column_stack((pcm[:, 0], pcm[:, 1])).astype(np.int16)
                        player.stdin.write(st.tobytes())
                except BrokenPipeError:
                    player = None

            agora = time.time()
            if agora - ultimo_print >= 0.12:
                ultimo_print = agora
                rms1 = float(np.sqrt(np.mean(m1 ** 2)))
                rms2 = float(np.sqrt(np.mean(m2 ** 2)))
                rms3 = float(np.sqrt(np.mean(m3 ** 2)))

                pk1 = int(np.max(np.abs(m1)))
                pk2 = int(np.max(np.abs(m2)))
                pk3 = int(np.max(np.abs(m3)))

                b1, db1 = barra_vu(rms1)
                b2, db2 = barra_vu(rms2)
                b3, db3 = barra_vu(rms3)

                st1 = "OK (Captando)" if pk1 > 5 else "MUDO (Verificar solda!)"
                st2 = "OK (Captando)" if pk2 > 5 else "MUDO (Verificar solda!)"
                st3 = "OK (Captando)" if pk3 > 5 else "MUDO (Verificar solda!)"

                if len(tdoa_m1) >= 256:
                    ang, t12, t13, t23 = estimar_direcao_graus(
                        np.array(tdoa_m1, dtype=np.float64),
                        np.array(tdoa_m2, dtype=np.float64),
                        np.array(tdoa_m3, dtype=np.float64),
                        fs=sr,
                    )
                else:
                    ang, t12, t13, t23 = estimar_direcao_graus(m1, m2, m3, fs=sr)

                # Limpa tela no terminal e mostra painel ao vivo
                sys.stdout.write("\033[2J\033[H")
                print("=========================================================================")
                print(f"  PAINEL DE TESTE DO DETECTOR ACÚSTICO | Pacote #{seq} | Taxa: {sr} Hz")
                print("=========================================================================")
                print(f"  M1 (Topo)    : [{b1}] {db1:5.1f} dBFS | RMS:{rms1:6.0f} | Pico:{pk1:5d} | {st1}")
                print(f"  M2 (Direita) : [{b2}] {db2:5.1f} dBFS | RMS:{rms2:6.0f} | Pico:{pk2:5d} | {st2}")
                print(f"  M3 (Esquerda): [{b3}] {db3:5.1f} dBFS | RMS:{rms3:6.0f} | Pico:{pk3:5d} | {st3}")
                print("-------------------------------------------------------------------------")
                if max(rms1, rms2, rms3) > 80:
                    print(f"  >>> DIREÇÃO ESTIMADA DO SOM: {ang:+6.1f}° (Δt12={t12:+.0f}µs, Δt13={t13:+.0f}µs, Δt23={t23:+.0f}µs)")
                else:
                    print("  >>> DIREÇÃO ESTIMADA DO SOM: [Aguardando som / palma acima do ruído de fundo...]")
                print("-------------------------------------------------------------------------")
                print("  Pressione [Ctrl+C] para encerrar e salvar os 3 arquivos .WAV gravados.")
                sys.stdout.flush()

    except KeyboardInterrupt:
        print("\nEncerrando captura...")
    finally:
        if player and player.stdin:
            player.stdin.close()
            player.wait()
        if ser:
            ser.write(b"T")
            ser.close()
        if sock:
            sock.close()
        salvar_wavs(historico_m1, historico_m2, historico_m3, sample_rate=sample_rate_atual)

if __name__ == "__main__":
    main()

