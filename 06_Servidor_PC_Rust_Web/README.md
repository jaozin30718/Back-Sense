# Servidor Rust + Interface Web — Detector Acústico 3× INMP441

Servidor de alto desempenho em **Rust** para ingestão sincronizada (`DET3`), tratamento de áudio em tempo real (DSP + *Beamforming* Direcional), localização acústica **TDOA (GCC-PHAT)** e **Interface Web** via WebSockets.

---

## 1. Arquitetura do Motor Interno

1. **Ingestão (`src/protocol.rs`)**
   - **Wi-Fi UDP (`:5005`)**: receptor assíncrono com `SO_RCVBUF` de 1 MB.
   - **USB Serial (`921600 baud`)**: leitor nativo Linux via `libc::termios` + `poll` (envia `'B'` na conexão e `'T'` ao encerrar, sem depender de `libudev-dev`).
   - **Simulador Acústico Físico 360°**: gera sinais virtuais (`Voz Sintética`, `Pulso/Palma`, `Chirp`) com atrasos exatos pela geometria da PCB (`M1, M2, M3`) e ruído configurável para validar o radar e os filtros sem hardware conectado.
   - **Rastreador de Sequência e PLC (*Packet Loss Concealment*)**: calcula taxa de pacotes, perda (%), *jitter* (ms) e atenua buracos curtos (1–4 pacotes) com decaimento suave em vez de inserir zeros bruscos.

2. **Localização Acústica SRP-PHAT & GCC-PHAT (`src/tdoa.rs`)**
   - **SRP-PHAT (*Steered Response Power — Phase Transform*)**: varredura coerente de `360°` sobre as 3 funções GCC-PHAT superamostradas (`16×`), busca fina sub-grau + ajuste parabólico, cálculo de contraste espacial e exportação do **Mapa Polar de 72 setores (`5°`)** desenhado ao vivo no Radar.
   - **Mapa de Calor Acústico 360° em dB**: calcula a energia direcional por setor (`72 × 5°`) em `dBFS` (com suporte opcional a `Offset SPL` para leitura calibrada em `dB SPL`), exibida em escala térmica no radar com modos **Instantâneo** e **Acumulado (Pico)**, legenda de cores e leitura ao vivo no cursor.
   - **Robustez Campo Aberto ↔ Galpão Industrial**: VAD adaptativo ao piso móvel de ruído, **ponderação espectral por SNR** usando o `NoiseProfile` capturado (atenua bandas ocupadas por máquinas contínuas) e **Precedência de *Onset* (Efeito Haas)** para travar na onda direta antes dos ecos metálicos.
   - **GCC-PHAT Linear (Comparativo)**: mantido como opção selecionável em tempo real na interface Web (resolução por pseudoinversa `A^+` com validação de fechamento triangular $|\Delta t_{12} + \Delta t_{23} - \Delta t_{13}|$).

3. **Pipeline de Tratamento de Áudio DSP (`src/dsp.rs` & `src/spectral.rs`)**
   - **Beamformer Direcional *Delay-and-Sum* (DAS)**: alinha `M1`, `M2` e `M3` usando atrasos fracionários (interpolação cúbica Catmull-Rom) apontados automaticamente pelo radar TDOA ou travados manualmente ao clicar no radar.
   - **Filtros Biquad (`f64` Direct Form II Transposed)**: Passa-Alta (HPF), Passa-Baixa (LPF) e Notches de rede elétrica (`60 Hz` e `120 Hz`) ajustáveis em tempo real.
   - **Extração Espectral e Redução de Ruído STFT (`src/spectral.rs`)**: STFT Overlap-Add (janela *sqrt-Hann*, `N=512`, *hop* `256`) com captura manual do perfil de ruído (`1,5 s`), rastreamento adaptativo contínuo opcional (*Minimum Statistics*), supressão Ephraim-Malah + sobressubtração de Berouti com piso espectral configurável e sobreposição da curva de ruído no gráfico FFT.
   - **Noise Gate Suave + AGC + Soft Limiter (`tanh`)**: atenuação suave no silêncio, controle automático de ganho e proteção contra *clipping*.
   - **Analisador de Espectro FFT**: 128 bandas em `dBFS` (`0` a `Nyquist`).

4. **Reprodução Dual (Liga/Desliga), Gravação e Perfis (`src/recorder.rs`, `src/profiles.rs` & `static/`)**
   - **Áudio no Navegador**: streaming binário via WebSocket (`/ws/audio`) para **Web Audio API** com *jitter buffer* e controle de volume + botão **LIGAR / DESLIGAR**.
   - **Áudio Local no Servidor (`aplay`)**: saída opcional direta nas caixas de som do PC Linux com botão **LIGAR / DESLIGAR** dedicado na interface Web (ou `--aplay` no CLI).
   - **Gravação `.WAV` 4 Canais**: grava simultaneamente `M1_topo`, `M2_direita`, `M3_esquerda` e `processado` na pasta `gravacoes/`, com download direto pela interface Web.
   - **Perfis de Áudio (`.json`)**: salva, carrega, exclui e exporta/importa toda a configuração DSP (modo de saída, beamformer, HPF/LPF/Notch, subtração espectral, Noise Gate, AGC, ganho master e limiter) como arquivos `.json` em `perfis/`.

---

## 2. Como Compilar e Executar

> [!NOTE]
> O projeto inclui `Cargo.lock` travado com versões compatíveis com `rustc 1.75.0` (sem necessidade de pacotes `-dev` extras além do compilador Rust padrão).

```bash
cd "06_Servidor_PC_Rust_Web"

# Compilar em modo release (otimizado)
cargo build --release

# Executar escutando Wi-Fi UDP (:5005) e servindo interface Web em :8080
./target/release/detector_server_rust

# Ou iniciar diretamente no Simulador Acústico 360° para testes sem placa
./target/release/detector_server_rust --sim

# Ou iniciar via USB Serial e já com saída local aplay ligada
./target/release/detector_server_rust --serial /dev/ttyACM0 --aplay
```

Em seguida, abra no navegador:

```text
http://localhost:8080
```

### Opções de Linha de Comando

| Flag | Padrão | Descrição |
| :--- | :--- | :--- |
| `--web-port <porta>` | `8080` | Porta HTTP/WebSocket da interface Web |
| `--udp-port <porta>` | `5005` | Porta UDP para pacotes `DET3` do ESP32-S3 |
| `--serial <dispositivo>` | — | Inicia diretamente via USB Serial (ex.: `/dev/ttyACM0`) |
| `--sim` | — | Inicia no modo Simulador Acústico 360° |
| `--aplay` | desligado | Inicia com a saída local `aplay` ligada |

---

## 3. Testes Automatizados

```bash
cd "06_Servidor_PC_Rust_Web"
cargo test
```

