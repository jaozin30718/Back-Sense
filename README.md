# BackSense v2.0 — Detector Acústico Direcional Multi-Nó (`ESP32-S3` + `3× INMP441`)

Este repositório reúne a documentação, esquemáticos, projeto KiCad, pacote de fabricação a laser, firmware ESP32-S3, servidor principal em Rust (**BackSense v2.0**), interface Web, barramento **MQTT 3.1.1** e aplicativo mobile Android do sistema de monitoramento acústico espacial e ocupacional (**PI 2026 2°**).

---

## 1. Visão Geral da Arquitetura

Cada nó hardware captura áudio sincronizado em **3 canais (`32 kHz`)** por dois barramentos I2S em um **ESP32-S3-DevKitC-1 (`N16R8`)** com três microfones MEMS digitais **INMP441** dispostos em triângulo equilátero de `120 mm` sobre placa face simples (`150 × 200 mm`):

1. **Streaming Resiliente sobre UDP (`:5005` / `:5009`):**
   - Áudio em tempo real codificado dinamicamente em **`DET5` (IMA-ADPCM 4:1, 384 B/pacote)** ou **`DET4` (PCM 16-bit, 1455 B/pacote)** para preservar a fase/TDOA.
   - Recuperação de perdas de rede sem bloquear a captura DMA: **paridade XOR (`FEC4`)**, retransmissão seletiva via **NACK (`BSNK` na porta `:5009`)**, **Jitter Buffer** de reordenação no servidor e **PLC** bidirecional.
   - Telemetria e heartbeat binário **`BSST`** (`12 B` a cada `500 ms`) mantendo nós pausados visíveis como `online`.
2. **Comunicação Direta P2P entre ESP32-S3 (`UDP :5008`):**
   - **Eleição automática distribuída de IDs (`BSID`):** dispositivos recém-ligados negociam IDs únicos (`Nó A`, `Nó B`, ...) entre si por MAC sem depender do servidor.
   - **Sincronização e comandos P2P (`BSCM`):** comandos propagados diretamente entre nós com deduplicação por `cmd_seq`, incluindo disparo físico pelo botão **`BOOT` (`GPIO 0`)**: toque curto pisca os LEDs de identificação em sincronia P2P e pressão longa (`>= 1,2 s`) pausa/retoma o streaming em rede. O LED RGB onboard (`RGB_BUILTIN`) permanece **desligado por padrão**, piscando apenas quando acionado.
3. **Barramento MQTT 3.1.1 + Controle Remoto (`TCP :1883` & WebSocket `:8080`):**
   - **Broker MQTT 3.1.1 embutido** no próprio servidor `07_BackSense` (porta `1883`), sem necessidade de instalar Mosquitto à parte, com suporte opcional a **Bridge para broker externo** (`--mqtt-external` ou Web UI).
   - Os ESP32-S3 usam o cliente **`esp-mqtt` nativo** (com *Last Will and Testament* — `LWT`), enquanto o Web App (`:8080`) e o App Android controlam remotamente qualquer nó ou `ALL`: **Pausar/Retomar**, **Piscar LED**, **Sync LED P2P**, **Alternar Codec (`DET5`/`DET4`)**, **Ganho (`-6..+18 dB`)**, **Reeleger IDs** e **Reiniciar**.
4. **Processamento Acústico & NR-15 (`07_BackSense`):**
   - Motor **SRP-PHAT 360°** ponderado por coerência (MSC) para direcionamento em ambientes ruidosos/reverberantes, **Beamformer de Zelinski**, subtração espectral STFT adaptativa, **triangulação 2D multi-nó** com filtro $\alpha$-$\beta$, dosimetria ocupacional **NR-15 / ISO 45001** em SQLite e gravação automática de evidências `.wav`.

---

## 2. Estrutura de Pastas

| Pasta / Arquivo | Conteúdo |
| :--- | :--- |
| [README.md](./README.md) | Visão geral, portas, tópicos MQTT e guia de execução |
| [01_Documentacao_e_Descritivo/](./01_Documentacao_e_Descritivo/) | Descritivos do circuito (`DESCRITIVO_CIRCUITO.md`), arquitetura (`DESCRICAO_PROJETO.md`), melhorias DSP (`PLANO_MELHORIA_AUDIO_ESP32S3.md`) e esquemático Rev. 5 |
| [02_Diagramas_e_Projeto_KiCad/](./02_Diagramas_e_Projeto_KiCad/) | Projeto fonte KiCad (`Detector.kicad_sch`, `Detector.kicad_pcb`, footprints e 3D) e diagramas exportados |
| [03_Fabricacao_Laser_e_Soldagem/](./03_Fabricacao_Laser_e_Soldagem/) | Arquivos Gerber/SVG/DXF/PDF de fabricação a laser e guias visuais de soldagem |
| [04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino](./04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino) | Firmware Dual-Core FreeRTOS ESP32-S3: I2S 3 canais, Biquad/Notch/TxCanceller, `DET5`/`DET4` dinâmico, `FEC4`/`BSNK`, P2P `:5008`, `BSST`/`BSCM` e `esp-mqtt` |
| [07_BackSense/](./07_BackSense/) | **BackSense v2.0 (Servidor Principal em Rust)**: Web Server (`:8080`), WebSockets, Broker MQTT embutido (`:1883`) + Bridge, SRP-PHAT 2D, Beamforming, SQLite NR-15 e interface Web |
| [app/](./app/) | **App Android (Kotlin / Jetpack Compose)**: decibelímetro multi-nó em tempo real via WebSocket (`:8080`) ou MQTT TCP direto (`:1883`), alertas NR-15 e controle remoto ESP32/P2P |
| [05_Servidor_PC_Python/](./05_Servidor_PC_Python/) | Servidor CLI e GUI Tkinter legados em Python para testes iniciais UDP/Serial |
| [06_Servidor_PC_Rust_Web/](./06_Servidor_PC_Rust_Web/) | Protótipo inicial do servidor Web em Rust |

---

## 3. Portas de Rede e Tópicos MQTT

### 3.1. Mapa de Portas

| Porta / Protocolo | Direção | Função |
| :--- | :--- | :--- |
| **`5005` UDP** | ESP32 → Servidor | Streaming de áudio (`DET5`/`DET4`), paridade `FEC4` e status `BSST` |
| **`5008` UDP Broadcast** | ESP32 ↔ ESP32 | Descoberta/eleição P2P de IDs (`BSID`) e comandos P2P (`BSCM`) |
| **`5009` UDP** | Servidor → ESP32 | Retransmissão seletiva NACK (`BSNK`) e comandos remotos (`BSCM`) |
| **`1883` TCP** | Broker MQTT 3.1.1 | Broker embutido no `07_BackSense` (ou bridge externo) para ESPs, App Android e clientes externos |
| **`8080` HTTP/WS** | Clientes → Servidor | Interface Web, `/ws/telemetry`, `/ws/audio`, `/api/remote`, `/api/mqtt`, `/api/reports` |

### 3.2. Tópicos MQTT (`backsense/#`)

| Tópico | Direção / Flag | Conteúdo |
| :--- | :--- | :--- |
| `backsense/telemetry` | Servidor → Assinantes | Resumo JSON leve (NR-15, nós online/pausados, rede, triangulação, status MQTT) a ~2 Hz |
| `backsense/nodes/{id}/telemetry` | Servidor → Assinantes | Métricas de áudio, SPL e DoA do nó (`a`, `b`, ...) |
| `backsense/nodes/{id}/status` | ESP32 / Servidor (`retained`) | Estado online, `paused`, `codec` (`DET5`/`DET4`), `gain_db`, `rssi`, `peers` |
| `backsense/nodes/{id}/lwt` | Broker (`LWT retained`) | Publicado automaticamente (`{"online":false}`) em queda abrupta do ESP32 |
| `backsense/nodes/{id\|all}/cmd` | Web / App / Externo → ESP32 | Comando remoto JSON `{"action":"...","value":0}` ou texto (`"pause"`, `"blink"`, `"reboot"`, etc.) |
| `backsense/p2p/cmd` | ESP32 / Web / App → Todos | Sincronização P2P distribuída (ex.: `p2p_sync_blink`, `p2p_sync_pause`) |
| `backsense/nr15/alerts` | Servidor → Assinantes | Disparos imediatos `WARNING` (`>= 82 dB`) e `CRITICAL` (`>= 85 dB`) |

---

## 4. Como Executar Rapidamente

### 4.1. Servidor Principal BackSense v2.0 (`07_BackSense/`)

```bash
cd 07_BackSense

# Executar servidor Web (:8080), ingestão UDP (:5005) e Broker MQTT embutido (:1883)
cargo run --release

# Opcional: iniciar conectado ao simulador 2D ou fazendo bridge para um broker MQTT externo
cargo run --release -- --sim --mqtt-external 192.168.0.10:1883

# Rodar suíte de testes unitários e de protocolo (56 testes)
cargo test
```

Acesse a interface Web em **`http://localhost:8080`**.

### 4.2. Firmware ESP32-S3 (`04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino`)
1. Na Arduino IDE (com pacote **esp32 by Espressif 3.x**), abra diretamente via **Arquivo → Abrir...** o arquivo [teste_detector_esp32s3.ino](./04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino) *(não copie trechos parciais para rascunhos `sketch_*`)*.
2. Configure a placa **`ESP32S3 Dev Module`** (recomendado ativar **PSRAM: `OPI PSRAM`** no módulo N16R8; `USB CDC On Boot` conforme a porta usada).
3. Ajuste `WIFI_SSID`, `WIFI_PASS` e `SERVER_IP` no topo do sketch (a porta MQTT `1883` aponta para `SERVER_IP`).
4. Compile e grave nos ESP32-S3.

### 4.3. Aplicativo Android (`app/`)
1. Abra `app/` no Android Studio ou compile via Gradle CLI (no ambiente local com JDK 25 e Android SDK):

```bash
cd app
JAVA_HOME=/usr/lib/jvm/java-25-openjdk-amd64 ANDROID_HOME=/home/jaov30718/.android-sdk \
  ./gradlew :app:testDebugUnitTest :app:assembleDebug --no-daemon
```

2. O APK de depuração será gerado em `app/app/build/outputs/apk/debug/app-debug.apk`.
3. Na aba **Ajustes** do app, informe o **IP do Servidor PC** e escolha o transporte: **WebSocket (`:8080`)** ou **Broker MQTT Direto (`:1883`)**.

### 4.4. Ferramentas Python Legadas (`05_Servidor_PC_Python/`)

```bash
cd 05_Servidor_PC_Python
pip install -r requirements.txt
python3 gui_detector.py
```

> [!NOTE]
> Os arquivos raster bitmap pesados (`BMP/` de 2400 e 4800 DPI) gerados para LaserGRBL foram omitidos deste diretório para manter o repositório enxuto e podem ser reexportados a partir dos vetoriais em [03_Fabricacao_Laser_e_Soldagem/](./03_Fabricacao_Laser_e_Soldagem/).
