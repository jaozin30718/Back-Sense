# Descrição Completa do Projeto — Detector Acústico Direcional 3× INMP441

## 1. Objetivo e Conceito do Sistema

O projeto **Detector** é um sistema embarcado de **localização angular de fontes sonoras (2D / 360°)** por diferença de tempo de chegada (**TDOA — *Time Difference of Arrival***). Três microfones digitais MEMS **INMP441** são posicionados nos vértices de um **triângulo equilátero de 120,0 mm de lado** em uma placa de circuito impresso de face simples (`150,0 × 200,0 mm`). Quando uma onda sonora atinge o arranjo, o pequeno atraso temporal entre a chegada do som em cada cápsula permite que o computador estime a direção de origem do evento acústico em graus (`0°` a `±180°`).

Além da estimativa direcional, o sistema realiza aquisição, filtragem digital em tempo real no microcontrolador, reprodução de áudio ao vivo no PC, monitoramento por osciloscópio/VU meter e gravação multicanal em arquivos `.wav`.

---

## 2. Arquitetura Geral

```mermaid
flowchart LR
    subgraph PCB["Hardware (PCB Face Simples B.Cu 150x200 mm)"]
        M1["M1 INMP441<br/>DATA_A Left"]
        M2["M2 INMP441<br/>DATA_A Right"]
        M3["M3 INMP441<br/>DATA_B Left"]
        M1 & M2 -->|"DATA_A (GPIO6)"| ESP
        M3 -->|"DATA_B (GPIO7)"| ESP
        ESP["ESP32-S3-DevKitC-1 N16R8<br/>I2S0 Master + I2S1 Slave"]
    end

    subgraph FW["Firmware ESP32-S3 (FreeRTOS Dual-Core)"]
        C1["Core 1: Task AudioI2S<br/>Captura I2S DMA + DSP Biquad/Notch"]
        Q["QueueHandle_t<br/>32 blocos (~240 ms)"]
        C0["Core 0: Task RedeSerial<br/>Wi-Fi UDP :5005 / USB Serial"]
        ESP --> C1 --> Q --> C0
    end

    subgraph PC["Servidor PC Python"]
        RX["Recepção DET3<br/>(UDP ou USB)"]
        TDOA["GCC-PHAT + Min. Quadrados<br/>Radar 360° + Osciloscópio"]
        PLAY["AudioOutputThread<br/>Jitter Buffer 200 ms + aplay"]
        WAV["Gravador .WAV<br/>3 canais separados"]
        C0 -->|"Wi-Fi UDP / USB"| RX
        RX --> TDOA
        RX --> PLAY
        RX --> WAV
    end
```

---

## 3. Hardware e Arranjo Acústico

### 3.1. Geometria do Arranjo Triangular
- **Dimensões da PCB:** `150,0 mm × 200,0 mm`, cobre apenas na face inferior (**face simples `B.Cu`**), sem vias e sem jumpers nas malhas ativas de áudio e alimentação.
- **Triângulo de microfones:** lados de **`120,0 mm`** entre centros dos módulos `M1`, `M2` e `M3`. Considerando velocidade do som $c \approx 343\text{ m/s}$, a diferença máxima de tempo entre quaisquer dois microfones é de $\Delta t_{\max} \approx 350\ \mu\text{s}$.
- **Equalização física das trilhas I2S (Skew Matching):** na revisão final adaptada para fabricação a laser (broca de `1,50 mm`), as trilhas de dados dos 3 microfones receberam serpentinas de compensação para igualar os comprimentos físicos acumulados em **`399,104 mm`** (diferença inferior a `0,0002 mm` / skew `< 0,001 ps`), preservando a integridade temporal e visual do barramento.

### 3.2. Subsistema LoRa (Reserva na PCB vs. Arquitetura Conceitual)
A placa reserva espaço mecânico e pads para o módulo LoRa **XL1276-P01 (SX1276 915 MHz)** (`U2`), pad de antena RF (`AE1`), filtro `FB2`, capacitores `C5, C6, C8, C9` e pontos de teste `TP1..TP4`, conforme previsto na **Revisão 5** ([circuito_rev5.pdf](./circuito_rev5.pdf) e [Esquematico_Rev5_Com_LoRa.pdf](../02_Diagramas_e_Projeto_KiCad/Diagramas_Exportados/Esquematico_Rev5_Com_LoRa.pdf)). Para manter a PCB atual 100% em **face simples (`B.Cu`)** sem cruzamentos nem jumpers, as trilhas SPI/controle entre o ESP32-S3 e o módulo `U2` não foram conectadas nesta revisão da placa ([Esquematico_Atual_Detector.pdf](../02_Diagramas_e_Projeto_KiCad/Diagramas_Exportados/Esquematico_Atual_Detector.pdf)), ficando o protótipo operacional focado na aquisição e transmissão de áudio de alta taxa via Wi-Fi / USB.

---

## 4. Firmware do ESP32-S3 (Nível 5 — Alta Definição)

O código-fonte encontra-se em [teste_detector_esp32s3.ino](../04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino).

### 4.1. Aquisição Síncrona I2S Dual (`driver/i2s_std.h`)
- **I2S0 (Master RX)** gera `BCLK` (`GPIO4`) e `WS` (`GPIO5`) e recebe `DATA_A` (`GPIO6`) contendo **M1** (slot esquerdo, `L/R = GND`) e **M2** (slot direito, `L/R = /MIC_3V3`).
- **I2S1 (Slave RX)** recebe `DATA_B` (`GPIO7`) contendo **M3** (slot esquerdo, `L/R = GND`) e compartilha fisicamente `GPIO4` e `GPIO5` por roteamento interno na **GPIO Matrix** do ESP32-S3 antes de habilitar os canais.
- **Ressincronização no arranque:** ambos os canais são desabilitados e reabilitados com o **Slave (`I2S1`) antes do Master (`I2S0`)**, garantindo alinhamento na borda 0 de `WS`.
- **Warm-up:** descarte dos primeiros `68` blocos (`~510 ms` a `32 kHz`) no boot para aguardar a estabilização dos microfones INMP441 e dos filtros IIR.

### 4.2. Pipeline DSP em Tempo Real (Fase Preservada para TDOA)
Cada amostra de 24 bits úteis (`raw_i2s >> 8`) de M1, M2 e M3 passa exatamente pela **mesma cadeia de processamento com coeficientes idênticos**, evitando defasagens relativas artificiais que distorceriam o cálculo TDOA:
1. **Taxa e bloco atuais:** `SAMPLE_RATE = 32000 Hz`, `BLOCK_SAMPLES = 240` amostras por canal (~133,3 pacotes/s; tamanho do pacote = `1454 bytes`, abaixo do limite de `1460 bytes` sem fragmentação UDP).
2. **DC Blocker IIR (1ª ordem, `fc ≈ 20 Hz`):** remove o nível DC nativo dos microfones MEMS.
3. **Ganho digital fixo em `float32`:** `AUDIO_GAIN_DB = +9.0 dB` (~2,82× em relação ao fundo de escala de 24 bits).
4. **Filtro Passa-Faixa Biquad (Butterworth 2ª ordem):**
   - Passa-alta: `HPF_CUTOFF_HZ = 145.0 Hz` (atenua zumbido de rede `60 Hz`, batidas mecânicas na mesa e vento).
   - Passa-baixa: `LPF_CUTOFF_HZ = min(0.42 × SAMPLE_RATE, 13500.0) = 13440 Hz` a `32 kHz` (limpeza de chiado próximo a Nyquist).
5. **Filtros Notch Biquad (`Q = 8.0`):** sintonizados dinamicamente na cadência real dos bursts de transmissão Wi-Fi e seus harmônicos (`TX_PULSE_HZ = SAMPLE_RATE / BLOCK_SAMPLES = 133,33 Hz`, `266,67 Hz` e `400,00 Hz`), suprimindo ruído eletromagnético cíclico do rádio TX no barramento `3V3`.
6. **Soft Limiter C1 (`tanh`):** 100% linear até `LIMITER_KNEE = 70%` (`±22937`), suavizando apenas picos muito intensos (palmas próximas) sem *hard clipping*.

### 4.3. Concorrência Dual-Core FreeRTOS e Wi-Fi
- **Task `AudioI2S` (Core 1, prioridade 6):** leitura I2S DMA + DSP e enfileiramento em `audio_queue` (`32` blocos ≈ `240 ms`).
- **Task `RedeSerial` (Core 0, prioridade 2):** consumo da fila, envio UDP para `SERVER_IP:5005` e saída USB Serial (telemetria textual em VU meter por padrão, ou pacotes binários com comando `'B'` / retorno `'T'`).
- **RF otimizada:** `WiFi.setSleep(false)`, seleção do AP de melhor RSSI no scan inicial e `WIFI_TX_POWER = WIFI_POWER_15dBm` para diminuir picos de corrente no barramento de `3,3 V`.

---

## 5. Protocolo Binário `DET3`

Cada pacote enviado por UDP ou USB binário possui **`14 + 6 × num_samples` bytes** em *little-endian* (`struct AudioPacket`):

| Campo | Tipo | Bytes | Descrição |
| :--- | :--- | :---: | :--- |
| `magic` | `uint8_t[4]` | 4 | Assinatura fixa `"DET3"` |
| `seq` | `uint32_t` | 4 | Número sequencial do pacote |
| `sample_rate` | `uint32_t` | 4 | Taxa de amostragem em Hz (ex.: `32000`) |
| `num_samples` | `uint16_t` | 2 | Amostras por canal no pacote (ex.: `240`) |
| `pcm` | `int16_t[N][3]` | `6 × N` | Amostras intercaladas: `[M1, M2, M3]` |

A presença de `sample_rate` e `num_samples` no cabeçalho permite que o servidor Python adapte automaticamente reprodução, janelas TDOA e gravação `.wav` quando a taxa do firmware muda (`16 kHz`, `32 kHz`, `48 kHz`).

---

## 6. Software no Computador (`05_Servidor_PC_Python/`)

### 6.1. Interface Gráfica (`gui_detector.py`)
- **Recepção dual:** suporta Wi-Fi UDP (`0.0.0.0:5005`, recomendado para `32 kHz`) e USB Serial (`pyserial` ou implementação nativa `LinuxSerialNativa` via `termios`/`select`).
- **Radar Acústico TDOA 360°:** janela adaptativa proporcional à taxa (`~18 ms` — `576` amostras a `32 kHz`), algoritmo **GCC-PHAT** com interpolação `8x` (`max_tau = 0,0005 s`) entre os 3 pares `(M1,M2)`, `(M1,M3)`, `(M2,M3)` e solução de direção por mínimos quadrados (`numpy.linalg.lstsq`).
- **Osciloscópio multicanal e VU Meters:** exibição em tempo real de RMS, pico, dBFS e diagnóstico automático de captação/solda de cada microfone.
- **Reprodução ao vivo (`AudioOutputThread`):** player assíncrono via `aplay` com detecção automática de `sample_rate`, **jitter buffer inicial de `200 ms`** e descarte controlado apenas em caso de fila cheia (~720 ms máximo), evitando engasgos causados por variação de latência Wi-Fi.
- **Gravador multicanal:** gera 3 arquivos mono sincronizados (`gravacao_<timestamp>_M1_topo.wav`, `M2_direita.wav`, `M3_esquerda.wav`).

### 6.2. Servidor CLI (`servidor_teste_detector.py`)
Ferramenta leve em linha de comando com VU meter no terminal, cálculo TDOA/GCC-PHAT (interpolação `16x`), escuta ao vivo via `aplay`/`paplay` (`--escutar 1|2|3|stereo`), captura `--usb` / `--udp` e salvamento automático dos `.wav` ao encerrar com `Ctrl+C` (além da flag `--gui` que abre `gui_detector.py`).

