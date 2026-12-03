# Documentação Completa e Guia de Apresentação — BackSense v2.0

**Projeto Integrador — 6º Semestre • Equipe Z Engineer’s**  
**Sistema de Monitoramento Acústico Direcional Multi-Nó em Tempo Real (`ESP32-S3` + `3× INMP441` + `Rust/Axum` + `MQTT 3.1.1` + `Web UI` + `Android Kotlin/Compose`)**

Este documento consolida toda a arquitetura, engenharia de hardware, firmware embarcado, processamento digital de sinais (DSP), localização acústica 2D/3D, protocolos de rede, interfaces (Painel Web, Editor de Sala e Aplicativo Android), cenários de aplicação, glossário completo de todos os termos exibidos nos slides de [BackSense_v2_Apresentacao_Atualizada.pptx](../BackSense_v2_Apresentacao_Atualizada.pptx) e um roteiro de estudo e respostas para a banca.

---

## Sumário

1. [Visão Geral do Projeto, Problema e Equipe (Slides 1–3)](#1-visão-geral-do-projeto-problema-e-equipe-slides-13)
2. [Arquitetura Geral e Fluxo de Dados (Slide 5)](#2-arquitetura-geral-e-fluxo-de-dados-slide-5)
3. [Hardware Embarcado e Firmware Dual-Core ESP32-S3 (Slide 4)](#3-hardware-embarcado-e-firmware-dual-core-esp32-s3-slide-4)
4. [Técnicas de Localização Acústica e Triangulação 2D/3D (Slide 6)](#4-técnicas-de-localização-acústica-e-triangulação-2d3d-slide-6)
5. [Técnicas de Processamento de Áudio DSP, WPE e Dosimetria NR-15 (Slide 7)](#5-técnicas-de-processamento-de-áudio-dsp-wpe-e-dosimetria-nr-15-slide-7)
6. [Rede Resiliente, P2P, Auto-IP (`BSSR`) e MQTT 3.1.1 (Slide 8)](#6-rede-resiliente-p2p-auto-ip-bssr-e-mqtt-311-slide-8)
7. [Descrição Completa das Interfaces (Site/Painel Web e App Android)](#7-descrição-completa-das-interfaces-sitepainel-web-e-app-android)
8. [Cenários de Aplicação (Slides 9 e 10)](#8-cenários-de-aplicação-slides-9-e-10)
9. [Glossário Completo de Termos e Siglas dos Slides](#9-glossário-completo-de-termos-e-siglas-dos-slides)
10. [Guia Prático para o Grupo de Apresentação (Roteiro + Banca)](#10-guia-prático-para-o-grupo-de-apresentação-roteiro--banca)

---

## 1. Visão Geral do Projeto, Problema e Equipe (Slides 1–3)

### 1.1. O Problema Resolvido

Medições pontuais com decibelímetros convencionais informam apenas um número instantâneo global em decibéis (`dB`), sem responder às perguntas críticas de engenharia, segurança do trabalho e vigilância:
- **De onde** veio o ruído (ângulo/direção e posição exata no ambiente)?
- **Qual máquina ou evento** gerou o pico sonoro em um galpão com múltiplos equipamentos funcionando ao mesmo tempo?
- **Como distinguir o som real da fonte** de reflexões/ecos em paredes e pisos rígidos?
- **Quanto tempo acumulado** um trabalhador ficou exposto ao longo do turno (dose NR-15) e **há registro auditável** (gravação de áudio e banco histórico) do evento?

O **BackSense v2.0** resolve esse conjunto de problemas usando nós sensores de baixo custo baseados em **ESP32-S3** com **3 microfones MEMS digitais INMP441** em arranjo triangular, transmitindo áudio sincronizado por Wi-Fi para um servidor central de alto desempenho em **Rust**, capaz de calcular direção de chegada (**DoA**), triangular fontes em **2D/3D** sobre a planta baixa real, limpar o áudio em tempo real (**Beamforming + WPE + Denoiser STFT**), calcular dosimetria **NR-15 / ISO 45001** e distribuir tudo para **Painel Web**, **Broker MQTT 3.1.1** e **Aplicativo Android**.

### 1.2. Evolução: Abordagem Tradicional vs. BackSense v2.0 (Slide 3)

| Dimensão | Abordagem Tradicional | BackSense v2.0 (Implementado) |
| :--- | :--- | :--- |
| **Medição & Histórico** | Leituras manuais avulsas sem contexto temporal ou evidência. | Monitoramento contínuo (`32 kHz`), média energética real (**Leq**) persistida em **SQLite** (`backsense.db`) e alertas NR-15. |
| **Localização Espacial** | Informa apenas intensidade global (`dB`), sem apontar a fonte. | **SRP-PHAT 360°/180°** + triangulação multi-nó **2D/3D** em planta baixa considerando altura `Z`. |
| **Reverberação & Eco** | Reflexões em paredes geram leituras erradas e interseções fantasma. | Coerência espectral (**MSC**), precedência (**efeito Haas**), **consenso global 3+ nós** e dereverberação **WPE** online. |
| **Rede & Gestão** | Equipamento isolado ou dependente de fiação e gateways caros. | Streaming **UDP resiliente** (`ADPCM + FEC + NACK`), **P2P** entre ESPs, **MQTT 3.1.1 embutido**, Painel Web e App Android. |
| **Evidências & Escuta** | Sem registro auditável nem filtragem sonora do evento. | Gravação automática `.wav` (4 canais com remendo pós-NACK) e escuta remota limpa via **Beamformer**. |

### 1.3. Integrantes e Papéis (Slide 2)

| Integrante | Função | Responsabilidades no Projeto |
| :--- | :--- | :--- |
| **Luan Pinheiro** | Líder | Documentação técnica, matriz de calibração acústica, gestão de entregas e apresentações. |
| **João** | Eletrotécnico | Hardware embarcado (`ESP32-S3 N16R8`, PCB `3× INMP441`, `I2S+DMA`), protocolos de rede (`UDP/FEC/NACK`, `P2P`, `MQTT`), arquitetura de software, servidor em tempo real (`Rust/Axum + SQLite`) e Painel Web. |
| **Leonan Gonçalves e Deborah Silva** | Desenvolvedores | Aplicativo Android (`Kotlin / Jetpack Compose`) e site de apresentação do projeto. |
| **Matheus Patrício e Giulia Serafim** | Designers | Design de interface (UI/UX), identidade visual e modelagem/impressão 3D do gabinete estrutural. |

### 1.4. Stack Tecnológica e Portabilidade

- **Firmware Embarcado:** C++ (Arduino Core `esp32` 3.x + ESP-IDF `driver/i2s_std.h` e `esp-mqtt`) rodando sobre **FreeRTOS Dual-Core** no `ESP32-S3-DevKitC-1 N16R8`.
- **Servidor Central (`07_BackSense/`):** **Rust** (Edition 2021) com **Axum 0.7** (HTTP + WebSockets), **Tokio** (runtime assíncrono), **rustfft** (FFTs/STFT/PHAT), **rusqlite** (SQLite embutido) e **hound** (exportação `.wav`).
- **Painel Web Operacional (`07_BackSense/static/`):** HTML5, CSS3 e JavaScript puro com renderização Canvas 2D de alta taxa e **Web Audio API** para escuta ao vivo no navegador.
- **Aplicativo Android (`app/`):** Kotlin + **Jetpack Compose** (Material 3), **OkHttp** (WebSocket + HTTP), cliente TCP **MQTT 3.1.1** nativo (`BackSenseMqttClient.kt`) e cliente de descoberta automática **UDP `BSSR`** (`BackSenseServerDiscovery.kt`).
- **Pacote Portátil em Pendrive (`BackSense_Pendrive/`):** Binários autônomos pré-compilados para rodar em qualquer PC sem precisar instalar Rust: `backsense_windows.exe` (compilado com target `x86_64-pc-windows-gnullvm` sem DLLs extras) e `backsense_linux` (estático `x86_64-unknown-linux-musl`), acompanhados de scripts (`iniciar_windows.bat` / `iniciar_linux.sh`) e do APK atualizado (`BackSense_Android.apk`). A descoberta automática de IP via beacon **`BSSR` (`:5008`)** permite trocar de notebook sem regravar o código dos ESPs nem digitar IP manualmente no celular.

---

## 2. Arquitetura Geral e Fluxo de Dados (Slide 5)

### 2.1. Diagrama de Arquitetura Ponta a Ponta

```mermaid
flowchart LR
    subgraph BORDA["1. Nó de Borda (ESP32-S3)"]
        MIC["3× INMP441 (120 mm)<br/>I2S0 Master + I2S1 Slave"] --> C1["Core 1: Captura 32 kHz<br/>DSP + DET5/DET4 + FEC4"]
        C1 --> C0["Core 0: Wi-Fi UDP/MQTT<br/>Ring NACK + P2P + Auto-IP BSSR"]
    end

    subgraph REDE["2. Vias de Rede"]
        UDP["UDP :5005 (Áudio, FEC4, BSST)<br/>UDP :5009 (NACK BSNK + Cmds)"]
        P2P["UDP Broadcast :5008<br/>P2P BSID/BSCM + Beacon BSSR"]
        MQTT["TCP :1883 (MQTT 3.1.1)<br/>Tópicos backsense/# + LWT"]
    end

    subgraph SRV["3. Servidor Rust (07_BackSense)"]
        RX["Ingestão + Jitter Buffer + PLC<br/>Beacon BSSR a cada 2 s"]
        TDOA["tdoa.rs: SRP-PHAT + MSC<br/>Haas + Partículas + 3D"]
        ROOM["room.rs: Triangulação 2D/3D<br/>LOS + Consenso 3+ + Tracker α-β"]
        DSP["dsp.rs + dereverb.rs:<br/>Zelinski + EQ + WPE + Denoiser"]
        NR15["db.rs + recorder.rs:<br/>IEC dB(A), SQLite Leq, WAV 4ch"]
        BRK["mqtt.rs: Broker :1883<br/>+ Bridge Externo Opcional"]
        RX --> TDOA --> ROOM
        RX --> DSP --> NR15
        RX --> BRK
    end

    subgraph UI["4. Interfaces & Clientes"]
        WEB["Painel Web (:8080)<br/>Galpão 2D + Engenharia + /config_room.html"]
        AND["App Android (Kotlin/Compose)<br/>WS :8080 ou MQTT :1883 + Auto-IP BSSR"]
    end

    C0 -->|"Streaming"| UDP --> RX
    C0 <-->|"P2P / Descoberta"| P2P <--> RX
    C0 <-->|"Pub/Sub + LWT"| MQTT <--> BRK
    SRV -->|"WS / REST"| WEB
    SRV <-->|"WS / REST / MQTT / BSSR"| AND
```

### 2.2. Mapa Completo de Portas de Rede

| Porta / Protocolo | Direção | Função no Sistema |
| :--- | :--- | :--- |
| **`5005` UDP** | ESP32 → Servidor | Streaming de áudio (`DET5` / `DET4` / `DET3`), pacotes de paridade `FEC4` e heartbeat `BSST` (a cada `500 ms`). |
| **`5007` UDP** | Servidor ↔ ESP32 | Sincronismo de relógio estilo PTP entre nós (quando habilitado no modo UDP Dual). |
| **`5008` UDP Broadcast** | ESP32 ↔ ESP32 / Srv → Todos | **Dupla função na mesma porta:** (1) Eleição de IDs `BSID` e comandos P2P `BSCM` entre ESPs; (2) Beacon `BSSR` enviado pelo servidor a cada `2 s` para ESP32-S3 e App Android descobrirem o IP/portas do servidor automaticamente. |
| **`5009` UDP** | Servidor → ESP32 | Pedidos de retransmissão seletiva NACK (`BSNK`) e comandos remotos unicast (`BSCM`). |
| **`1883` TCP** | Broker MQTT 3.1.1 | Broker embutido no próprio servidor Rust (`src/mqtt.rs`) para ESP32 (`esp-mqtt`), App Android (modo MQTT direto) e integrações externas/bridge. |
| **`8080` HTTP / WebSocket** | Clientes ↔ Servidor | Interface Web (`/` e `/config_room.html`), WebSockets (`/ws/telemetry`, `/ws/audio`) e API REST (`/api/remote`, `/api/mqtt`, `/api/reports`, `/api/room`, `/api/dsp`, `/api/profiles`, `/api/recordings`, `/api/source`). |

### 2.3. Tópicos do Barramento MQTT 3.1.1 (`backsense/#`)

| Tópico | Direção / Flag | Conteúdo |
| :--- | :--- | :--- |
| `backsense/telemetry` | Servidor → Assinantes | Resumo JSON leve (~`2 Hz`) com status NR-15 global, nós online/pausados, métricas de rede, fontes trianguladas e estado do broker MQTT. |
| `backsense/nodes/{id}/telemetry` | Servidor → Assinantes | Métricas individuais do nó (`a`, `b`, `c`, ...): nível SPL, pico e ângulo DoA no mundo. |
| `backsense/nodes/{id}/status` | ESP32 / Servidor (`retained`) | Estado retido do nó: online, pausado, codec ativo (`DET5`/`DET4`), ganho dB, RSSI Wi-Fi e quantidade de pares P2P. |
| `backsense/nodes/{id}/lwt` | Broker (`LWT retained`) | Publicado automaticamente pelo broker (`{"online":false}`) quando um ESP32 perde conexão abruptamente. |
| `backsense/nodes/{id\|all}/cmd` | Web / App / Externo → ESP32 | Comandos remotos JSON `{"action":"...","value":...,"cmd_seq":...}` (`pause`, `resume`, `blink`, `set_gain`, `set_codec`, `reelect`, `reboot`). |
| `backsense/p2p/cmd` | ESP32 / Web / App → Todos | Sincronização distribuída entre todos os nós (`p2p_sync_blink`, `p2p_sync_pause`). |
| `backsense/nr15/alerts` | Servidor → Assinantes | Alertas instantâneos `WARNING` (`>= 82 dB`) e `CRITICAL` (`>= 85 dB`) publicados para automação externa ou consumo direto no App Android. |

---

## 3. Hardware Embarcado e Firmware Dual-Core ESP32-S3 (Slide 4)

### 3.1. Placa de Circuito Impresso (PCB) e Geometria do Arranjo

- **Dimensões e Tecnologia de Fabricação:** PCB face simples (`B.Cu`) de **`150,0 × 200,0 mm`**, com **0 vias e 0 jumpers** nas malhas de áudio e alimentação, projetada para gravação a laser com canaleta de ablação de `1,00 mm` ao redor do plano de terra (`GND`) e furação unificada em `1,50 mm` (mais detalhes em [DESCRITIVO_CIRCUITO.md](./DESCRITIVO_CIRCUITO.md)).
- **Arranjo Equilátero de `120 mm`:** Os três microfones MEMS digitais **INMP441** (`M1`, `M2`, `M3`) ocupam os vértices de um triângulo equilátero de `120,0 mm` de lado:
  - Na vista frontal pelo lado do cobre/soldagem (voltado ao ambiente): **`M1` no topo (`0°`)**, **`M2` à direita (`+120°`)** e **`M3` à esquerda (`-120°`)**.
  - **Equalização física de trilhas (*Skew Matching*):** Os três ramos de áudio receberam serpentinas de compensação igualando o comprimento acumulado em **`399,104 mm`**, eliminando descasamento elétrico de fase antes mesmo do processamento digital.
- **Condicionamento Elétrico e Isolamento RF:**
  - **Filtro de Alimentação (`/MIC_3V3`):** *Ferrite Bead* `FB1` (`MI0805K601R-10`, `600 Ω @ 100 MHz`) associada a banco de capacitores (`100 µF`, `10 µF`, `4,7 µF` e `3× 100 nF`) isola ruídos digitais e picos de corrente do rádio Wi-Fi (`+3V3`) do barramento dos microfones.
  - **Amortecimento I2S:** Resistores série `R1, R2 = 22 Ω` nos clocks `BCLK` (`GPIO4`) e `WS` (`GPIO5`) evitam *ringing* e sobreoscilação; resistores *pull-down* `R3, R4 = 100 kΩ` mantêm `/DATA_A` (`GPIO6`) e `/DATA_B` (`GPIO7`) estáveis em nível zero nos slots de alta impedância.
  - **Reserva LoRa (`XL1276-P01`):** A PCB reserva pads mecânicos para módulo LoRa 915 MHz (`U2`, antena `AE1` e `TP1..TP4`), isolados do barramento ativo para preservar a simplicidade face única na revisão atual.

### 3.2. Aquisição I2S Dual e Arquitetura Dual-Core FreeRTOS

O firmware ([teste_detector_esp32s3.ino](../04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino)) divide o processamento entre os dois núcleos do **ESP32-S3-DevKitC-1 N16R8** para garantir que oscilações do Wi-Fi nunca bloqueiem a amostragem acústica:

- **Core 1 — Captura `I2S+DMA` e DSP Embarcado (prioridade alta):**
  - Configura **dois barramentos I2S síncronos** via `driver/i2s_std.h`: **`I2S0` (Master RX)** gera `BCLK` (`2,048 MHz`) e `WS` (`32 kHz`) e lê `M1` (slot esquerdo, `L/R = GND`) e `M2` (slot direito, `L/R = /MIC_3V3`) em `GPIO6`; **`I2S1` (Slave RX)** recebe `M3` em `GPIO7`, compartilhando os mesmos clocks pela *GPIO Matrix* e habilitando o Slave antes do Master para alinhamento exato na borda 0 de `WS`.
  - Captura continuamente **3 canais em `32 kHz`** em blocos de **`240` amostras** (`7,5 ms` por bloco).
  - Aplica cadeia DSP idêntica nos 3 canais para preservar a fase/TDOA: **DC Blocker IIR** (`~20 Hz`), **Passa-Alta (`145 Hz`) + Passa-Baixa (`13.440 Hz`) Biquad Butterworth 2ª ordem**, **3 filtros Notch Biquad (`Q = 8,0`)** nos harmônicos da taxa de transmissão Wi-Fi (`133,33 Hz`, `266,67 Hz`, `400,00 Hz` — *TxCanceller*), ganho programável (`-6` a `+18 dB`) e **Soft Limiter (`tanh`)**.
  - Codifica o bloco em **`DET5` (IMA-ADPCM 4:1, `384 B`)** ou **`DET4` (PCM 16-bit, `1455 B`)**, calcula pacote XOR **`FEC4`** e grava na fila FreeRTOS + *ring buffer* de retransmissão NACK.
- **Core 0 — Conectividade, P2P, Auto-IP e MQTT:**
  - Ao ligar (com `AUTO_DISCOVER_SERVER_FIRST = 1`), aguarda inicialmente o beacon **`BSSR` na porta UDP `:5008`** antes de começar a transmitir áudio (`:5005`) ou abrir a sessão **`esp-mqtt` (`:1883`)**, descobrindo automaticamente o IP do computador servidor na rede sem precisar recompilar o firmware.
  - Gerencia o envio UDP (`:5005`), responde a pedidos `BSNK` (`:5009`) lendo do *ring buffer* sem travar o Core 1, participa da eleição P2P `BSID` e propaga/executa comandos `BSCM` (`:5008`/`:5009`) com deduplicação por `cmd_seq`, mantendo o cliente **`esp-mqtt` nativo** conectado com **LWT**.

### 3.3. Operação Física e Hardware Silencioso (*Zero-Noise Hardware*)

- **Botão físico `BOOT` (`GPIO 0`):**
  - **Toque curto:** dispara pisca de LED sincronizado em P2P (`p2p_sync_blink`) entre todas as placas da rede para identificação visual em campo.
  - **Pressão longa (`>= 1,2 s`):** alterna pausa/retomada sincronizada em P2P (`p2p_sync_pause`), interrompendo o streaming de áudio enquanto mantém o heartbeat `BSST` ativo.
- **LED RGB onboard (`RGB_BUILTIN`):** permanece **desligado por padrão** durante a operação contínua (*Zero-Noise Hardware*), evitando poluição luminosa e ruído adicional na linha `3V3`, acendendo/piscando somente durante a identificação solicitada.

---

## 4. Técnicas de Localização Acústica e Triangulação 2D/3D (Slide 6)

Implementadas em `07_BackSense/src/tdoa.rs` e `07_BackSense/src/room.rs`:

### 4.1. Motor SRP-PHAT Anti-Reverberação (`tdoa.rs`)

1. **TDOA (*Time Difference of Arrival*) e DoA (*Direction of Arrival*):**  
   Com velocidade do som $c = 343\text{ m/s}$ e separação de `120 mm` entre microfones, o atraso máximo físico entre duas cápsulas é limitado a `MAX_TAU_S = 450 µs`. Medindo a diferença de tempo entre os 3 pares `(M1, M2)`, `(M1, M3)` e `(M2, M3)`, determina-se o ângulo de chegada (**DoA**).
2. **GCC-PHAT vs. SRP-PHAT (`β = 0,75`):**
   - O **GCC-PHAT Linear** estima um único atraso por par de microfones via correlação cruzada generalizada ponderada pela fase (*Phase Transform*, que "branqueia" as magnitudes espectrais para ressaltar o pico temporal direto) e resolve o vetor por mínimos quadrados.
   - O **SRP-PHAT (*Steered Response Power with Phase Transform*)** — algoritmo principal do BackSense v2.0 — avalia diretamente a potência coerente somada dos 3 pares sobre uma **grade polar de `360°`** (`SRP_GRID_SIZE = 360`, exportada para a Web em `72` *bins* de `5°`), sendo muito mais imune a erros catastróficos quando 1 dos 3 pares sofre interferência ou reflexão. O expoente `PHAT_BETA = 0,75` equilibra imunidade a reverberação sem amplificar excessivamente frequências sem sinal.
3. **Coerência Espectral (MSC — *Magnitude-Squared Coherence*):**  
   Antes de calcular o PHAT, o motor mede a coerência entre os pares por faixa de frequência (`MSC_ALPHA_STEADY = 0,22` em som estável e `MSC_ALPHA_REVERB = 0,10` em queda reverberante). Frequências dominadas por campo difuso (baixa coerência entre os microfones) são suprimidas, impedindo que ruído ambiente de fundo gere falsos picos direcionais.
4. **Precedência Intra-Bloco (Efeito Haas) e Subjanelas de Welch:**  
   Na acústica humana (efeito Haas / lei do primeiro wavefront), os primeiros milissegundos de um som contêm a onda direta antes da chegada das reflexões das paredes. O algoritmo divide o bloco em subjanelas de Welch e prioriza os instantes iniciais do ataque sonoro na composição do mapa SRP.
5. **Detector de Cauda de Reverberação (`is_reverb_tail`) + Filtro de Partículas (`96` partículas):**  
   Quando a energia cai rapidamente logo após um som forte (cauda reverberante), o detector `is_reverb_tail` reduz o ganho de atualização do filtro de partículas (`PF_NUM_PARTICLES = 96`), evitando que ecos tardios "arrastem" o ponteiro de direção após o som direto terminar.
6. **Compensação Automática de Offset de Hardware (`M3`):**  
   Pequenas tolerâncias entre cápsulas ou barramentos I2S distintos (`DATA_A` vs. `DATA_B`) podem introduzir um deslocamento fixo em `M3` (limitado a `HW_OFFSET_MAX_S = 65 µs`, acompanhado em `12` setores angulares), compensado automaticamente pelo sistema.

### 4.2. Montagem Horizontal (`360°` / `180°`) e Vertical (`180°` Frontal 3D)

Cada nó na planta baixa pode ser configurado com montagem e campo de visão próprios:
- **Horizontal (Deitada) — Modo `360°`:** Cobre toda a volta ao redor do nó (ideal no centro do ambiente ou sobre máquinas), projetando 3 cascas de elevação (`SRP_ELEV_SHELLS`) para tolerar fontes mais altas ou mais baixas que a placa.
- **Horizontal — Modo `180°` (Apenas Frente ±90°):** Quando instalada junto a uma parede ou divisa, bloqueia fisicamente no modelo SRP e no filtro de raios qualquer som vindo pelas costas do painel (`|Δθ| > 90°`), eliminando reflexões na parede atrás do sensor.
- **Vertical (Em pé na parede) — Modo `180°` Frontal 3D:** Quando a placa é fixada na vertical (parede/poste alto apontando para dentro da sala), o motor varre um cone 3D real com **`27` ângulos de elevação (`-65°` a `+65°`)** e azimute frontal **`-90°` a `+90°`**, mantendo o azimute horizontal preciso mesmo quando a fonte sonora está muito abaixo ou acima do nó, e incorporando as cotas **`Z` de cada nó** e **`source_z` da fonte** na triangulação.

### 4.3. Triangulação Multi-Nó, Consenso Global 2D e Rastreador `α-β` (`room.rs`)

1. **Triangulação por Pares + Filtro de Visada Direta (LOS — *Line of Sight*):**  
   Pares de nós online que apontam feixes DoA convergentes geram interseções `(x, y)` no mapa do galpão. O algoritmo verifica se há **paredes ou máquinas/obstáculos** cadastrados bloqueando a visada direta entre o nó e a interseção: se houver pares com visada livre (*LOS*), as interseções obstruídas são descartadas.
2. **Consenso Global 2D (para `3+` nós ativos):**  
   Quando apenas 2 nós operam, uma reflexão especular em parede pode fazê-los cruzar em um ponto falso. Com **3 ou mais nós**, o algoritmo `global_srp_consensus` não cruza apenas um ângulo pontual por nó: ele avalia todos os **mapas completos `srp_polar`** sobre uma grade 2D do galpão, buscando o ponto `(x, y)` que maximiza a verossimilhança angular conjunta entre os nós (aplicando portão `CONSENSUS_GATE_M = 0,60 m` e penalidade em pontos ocluídos `CONSENSUS_OCCLUDED_L = 0,25`), rejeitando "fontes fantasma" geradas por um nó preso em reflexão de parede.
3. **Rastreador `α-β` com Função de Huber:**  
   Suaviza a trajetória 2D da fonte triangulada: a função de Huber reduz o peso de saltos abruptos (`> 0,50 m`) típicos de ruídos esporádicos, evitando que o marcador pisque na planta baixa sem perder resposta a deslocamentos reais.
4. **Simulador Acústico 2D/3D Integrado:**  
   Permite testar toda a geometria da sala antes da instalação real, simulando 3 tipos de sinal (*Voz/Impacto Industrial Harmônico*, *Pulso Percussivo Curto*, *Varredura Chirp*), controle de `SNR (0..45 dB)`, posição `(X, Y)` clicável ou em órbita automática, atenuação por distância, diferença interaural de nível (**ILD**), bloqueio por obstáculos e reflexões simuladas.

---

## 5. Técnicas de Processamento de Áudio DSP, WPE e Dosimetria NR-15 (Slide 7)

Implementadas em `07_BackSense/src/dsp.rs`, `07_BackSense/src/dereverb.rs`, `07_BackSense/src/db.rs` e `07_BackSense/src/recorder.rs`:

### 5.1. Pipeline Sequencial de Limpeza Sonora (5 Estágios)

```mermaid
flowchart LR
    IN["3 Canais M1, M2, M3"] --> S1["1. Beamformer DAS<br/>+ Pós-filtro Zelinski"]
    S1 --> S2["2. EQ Digital<br/>HPF + LPF + Notch 60/120 Hz"]
    S2 --> S3["3. Dereverb WPE Online<br/>RLS sub-banda STFT"]
    S3 --> S4["4. Denoiser STFT<br/>Ephraim-Malah + Min. Stat."]
    S4 --> S5["5. Dinâmica Final<br/>Noise Gate + AGC + Limiter tanh"]
    S5 --> OUT["Áudio Limpo<br/>Escuta Ao Vivo + .WAV Ch4"]
```

1. **Estágio 1 — Beamformer DAS + Pós-filtro Espacial de Zelinski:**  
   - O **DAS (*Delay-and-Sum*)** atrasa dinamicamente cada um dos 3 microfones de acordo com o ângulo alvo (automático via SRP-PHAT ou travado manualmente clicando no radar) para somar em fase o som vindo daquela direção e cancelar sinais vindos de fora do feixe.
   - O **Pós-filtro de Zelinski** usa a densidade espectral cruzada entre os 3 microfones alinhados para estimar quanto do sinal em cada frequência é ruído difuso vs. som direcional coerente, aplicando um ganho espectral (com piso `ZELINSKI_G_MIN = 0,22`) que entrega cerca de **`~13 dB` adicionais** de supressão contra ruído ambiente fora do eixo.
2. **Estágio 2 — EQ Digital:**  
   - **Passa-Alta (`HPF`, `20..500 Hz`, padrão `120 Hz`):** remove roncos graves, vento e vibrações estruturais.
   - **Passa-Baixa (`LPF`, `1.500..15.000 Hz`, padrão `12.000 Hz`):** corta chiado estridente fora da banda de interesse.
   - **Notch de Rede (`60 Hz` e harmônico `120 Hz`):** elimina zumbido característico da rede elétrica alternada.
3. **Estágio 3 — Dereverberação WPE Online (`dereverb.rs`):**  
   - O algoritmo **WPE (*Weighted Prediction Error*)** atua em sub-bandas STFT (`N_FFT = 512`, `HOP = 256` amostras) usando filtro adaptativo **RLS (*Recursive Least Squares*)** com atraso de predição `D = 2` frames, `L = 16` taps e fator de esquecimento `α = 0,995` (com simetrização Hermitiana, trava de norma em `g` e limite de ganho `|Z| <= |X|`).
   - Como prediz apenas componentes correlacionados com frames passados além de `D = 2`, remove **cauda reverberante tardia (`> 16 ms`)** sem "abafar" consoantes ou transientes diretos, adicionando `+16 ms` (`512` amostras) apenas quando ativado na interface.
4. **Estágio 4 — Denoiser Espectral STFT (`Ephraim-Malah + Minimum Statistics`):**  
   - Calcula subtração espectral pelo estimador MMSE-STSA de **Ephraim-Malah** (preservando naturalidade da voz e reduzindo artefato *musical noise*), controlada por intensidade (`0..100%`) e piso espectral anti-distorção (`-36` a `-6 dB`).
   - O perfil do ruído estacionário de fundo pode ser obtido por **captura manual de `1,5 s`** (botão dedicado no painel) ou atualizado em tempo real por **rastreamento contínuo de piso (*Minimum Statistics* de Martin-Doblinger)**.
5. **Estágio 5 — Dinâmica Final:**  
   - **Noise Gate suave** (`-70` a `-18 dBFS`), **AGC (*Automatic Gain Control*)** com alvo configurável (`-30` a `-6 dBFS`) e limite máximo (`0..24 dB`), e **Soft Limiter (`tanh`)** protegendo os ouvidos e caixas acústicas contra saturação brusca.

### 5.2. Dosimetria Ocupacional NR-15 / ISO 45001 e Evidências (`db.rs`, `recorder.rs`)

- **Ponderação `dB(A)` Real (IEC 61672):** Cada bloco de áudio passa por filtro de ponderação **A** (atenuando graves e agudos extremos para refletir a sensibilidade do ouvido humano conforme a norma **IEC 61672**), calibrado a partir do nível digital **`dBFS`** com o `Offset SPL` da sala (`88 dB` padrão, ajustável).
- **Projeção de Dose 8h e Fator de Dobra `Q = 5`:** Conforme a norma brasileira **NR-15 (Anexo 1)**, o limite para 8 horas contínuas é **`85 dB(A)`** e a cada **`+5 dB` (`Q = 5`)** o tempo máximo permitido cai pela metade (`90 dB(A) = 4 h`, `95 dB(A) = 2 h`, `100 dB(A) = 1 h`, etc.). O servidor calcula em tempo real a **Dose Projetada para 8 horas (%)** e o **Tempo Máximo de Exposição**.
- **Histórico `Leq` (`LAeq`) em SQLite (`backsense.db`):** Os níveis são acumulados usando **média energética logarítmica verdadeira**:
  $$L_{\text{eq}} = 10 \cdot \log_{10}\left(\frac{1}{N}\sum_{i=1}^{N} 10^{L_i / 10}\right)$$
  Isso evita a distorção estatística grave que ocorreria caso decibéis fossem somados por média aritmética comum.
- **Alertas Automáticos e Gravação `.wav` com Remendo Pós-NACK:**
  - Disparos **`WARNING` (`>= 82 dB`)** (nível de ação) e **`CRITICAL` (`>= 85 dB`)** são enviados instantaneamente pelo WebSocket, publicados em `backsense/nr15/alerts` e notificados no App Android.
  - O gravador gera arquivos **`.wav` multicanal (4 canais: `M1`, `M2`, `M3` e saída `DSP`)**. Caso algum pacote perdido chegue tardiamente por retransmissão NACK, o módulo `recorder.rs` realiza **remendo retroativo** na gravação em disco para preservar integridade pericial da evidência.

---

## 6. Rede Resiliente, P2P, Auto-IP (`BSSR`) e MQTT 3.1.1 (Slide 8)

### 6.1. Streaming UDP Resiliente e Codecs Dinâmicos

| Sigla / Recurso | Tamanho / Porta | Funcionamento no Sistema |
| :--- | :--- | :--- |
| **`DET5`** | `384 B` (`:5005`) | Codec padrão de áudio comprimido **IMA-ADPCM 4:1** em 3 canais (`240` amostras), mantendo fidelidade de fase para o TDOA com cerca de **1/4 da banda** do PCM puro (~380 kbps/nó vs. ~1,5 Mbps/nó). |
| **`DET4`** | `1455 B` (`:5005`) | Codec **PCM 16-bit linear** sem compressão, alternável **ao vivo (Live)** via comando remoto ou MQTT sem reiniciar o ESP32-S3, ideal para inspeção acústica/pericial máxima. |
| **`FEC4`** | `386` / `1457 B` (`:5005`) | **Paridade XOR (*Forward Error Correction*)**: pacote extra agrupando blocos anteriores. Quando 1 pacote isolado se perde no Wi-Fi, o servidor reconstrói as amostras **instantaneamente por XOR**, sem esperar retransmissão. |
| **`BSNK`** | `10 B` (`:5009`) | **NACK Seletivo (*Negative Acknowledgment*)**: se houver rajada de perda que supere o `FEC4`, o servidor envia `BSNK` na porta `:5009` pedindo apenas a sequência faltante; o ESP32 consulta seu *ring buffer* circular sem interromper a captura I2S. |
| **Jitter Buffer & PLC** | Memória Srv | O servidor reordena pacotes fora de sequência em um *Jitter Buffer* curto e aplica **PLC (*Packet Loss Concealment*) bidirecional** quando um pacote realmente não chega a tempo, evitando estalos audíveis. |
| **`BSST`** | `12 B` (`:5005`) | **Heartbeat binário** enviado a cada **`500 ms`**, mantendo nós pausados visíveis como `online` e reportando em tempo real estado de pausa, codec (`DET5`/`DET4`), ganho, RSSI Wi-Fi e quantidade de pares P2P. |

### 6.2. Inteligência P2P, Descoberta Automática (`BSSR`) e MQTT 3.1.1

- **Eleição Distribuída de IDs (`BSID`, `13 B`, UDP `:5008`):** Quando dois ou mais ESP32-S3 são ligados na rede Wi-Fi, eles trocam datagramas `BSID` em broadcast `:5008` comparando seus endereços **MAC** e negociando sozinhos IDs únicos (`Nó A`, `Nó B`, `Nó C`, ...), sem depender de tabela pré-gravada ou intervenção do servidor.
- **Comandos Diretos e Controle Remoto (`BSCM`, `12 B`, UDP `:5008` / `:5009`):** Propaga ações para um nó específico ou `ALL` (pausar/retomar, piscar LED, sincronizar LED/pausa em P2P, trocar codec, alterar ganho `-6..+18 dB`, reeleger IDs, reiniciar). A deduplicação por **`cmd_seq`** impede execução duplicada ou laços infinitos (*loop/eco*) quando um comando cruza UDP P2P, Broker MQTT local e Bridge externo.
- **Descoberta Automática de Servidor (`BSSR`, `10 B`, UDP `:5008`):** O servidor `07_BackSense` envia a cada **`2 s`** um beacon em broadcast UDP `:5008` contendo `"BSSR"` + portas `udp`, `mqtt` e `web`. Tanto os **ESP32-S3** (antes de iniciar o stream UDP e a conexão MQTT) quanto o **Aplicativo Android** (`BackSenseServerDiscovery.kt`) capturam esse beacon para descobrir automaticamente o IP da máquina onde o servidor está rodando — essencial ao usar o sistema pelo pendrive em qualquer notebook.
- **Broker MQTT 3.1.1 Embutido + Bridge (`src/mqtt.rs`, TCP `:1883`):** O servidor Rust já inclui seu próprio broker MQTT 3.1.1 completo (QoS 0/1, mensagens `retained`, wildcards `+` e `#`, **`LWT`** automático e cliente **`esp-mqtt`** nativo nos ESP32-S3), eliminando a necessidade de instalar Mosquitto separadamente, além de aceitar **Bridge externo** configurável por linha de comando (`--mqtt-external`) ou pelo Painel Web.
- **Validação por Testes Automatizados:** Suíte Rust no servidor (`07_BackSense`) validando TDOA 3D, consenso SRP, WPE, FEC/NACK, MQTT e dosimetria NR-15 (**`66` testes citados nos slides**; **`67` testes** no código atual com o teste do beacon `BSSR`), somada a **`11` testes unitários/Robolectric** no App Android (parser JSON, MQTT 3.1.1, alertas e descoberta `BSSR`).

---

## 7. Descrição Completa das Interfaces (Site/Painel Web e App Android)

> [!NOTE]
> **Distinção importante para a apresentação:** O projeto contempla **duas interfaces web com papéis distintos**:
> 1. **Painel Web Operacional em Tempo Real (`http://<IP_SERVIDOR>:8080`):** desenvolvido e embarcado diretamente dentro do servidor `07_BackSense` (`index.html`, `config_room.html`, `app.js`, `config_room.js`, `style.css`), usado durante operação/demonstração ao vivo.
> 2. **Site de Apresentação do Projeto:** página institucional/divulgação para apresentar o produto, equipe e proposta ao público (citada no Slide 2 sob responsabilidade de Leonan e Deborah, separada do painel operacional em tempo real).

### 7.1. Painel Web Operacional (`07_BackSense`, Porta `:8080`)

Acessível em qualquer navegador da rede (`http://localhost:8080` no PC ou `http://<IP_DA_REDE>:8080`). Divide-se em **Barra Superior Fixa + Banner Global de Alerta + 2 Abas Principais + Modal de Relatórios + Editor do Galpão (`/config_room.html`)**:

#### A. Barra Superior e Banner de Alerta (`index.html`)
- **Banner Global NR-15 / ISO 45001 (`#alertBanner`):** faixa de alerta no topo que acende quando há violação dos limiares (`>= 82` ou `>= 85 dB`), com botão rápido **`Ver Relatórios`**.
- **Faixa de 7 KPIs em Tempo Real:**
  1. `Nós Ativos` (`online/total`);
  2. `SPL Máx (A)` e `SPL Méd (A)`;
  3. `Dose 8h (NR-15)` em `%`;
  4. `Exp. Máx` (tempo restante permitido);
  5. `NR-15` (`NORMAL` / `ATENÇÃO` / `CRÍTICO`);
  6. `Trianguladas` (quantidade de fontes detectadas no mapa).
- **Ações de Navegação:** abas **`🏭 Galpão 2D`** e **`🎛 Engenharia & Áudio`**, botão **`📊 Relatórios NR-15`**, link **`📐 Configurar Galpão`** (`/config_room.html`), relógio ao vivo e selo de conexão WebSocket (`● CONECTADO` / `● DESCONECTADO`).

#### B. Aba 1 — Galpão 2D & NR-15 (`#viewFloorplan`)
Layout em três colunas:
1. **Sidebar Esquerda — Lista de Nós Acústicos (`#nodeList`):** exibe todos os nós cadastrados/conectados (`Nó A`, `Nó B`, ...) com status online/pausa, dB instantâneo e ângulo; clicar em um nó o seleciona. Possui atalho **`🎛 Abrir Engenharia do Nó Selecionado`**.
2. **Centro — Mapa 2D Interativo (`#mapCanvas`):**
   - **Toolbar de Camadas:** checkboxes independentes para **`Calor Gaussiano (dB)`**, **`Triangulação`** (marcadores das fontes com etiqueta e confiança), **`Feixes DoA`** (cones/raios saindo de cada nó) e **`Grade (m)`**.
   - **Controles e Legenda:** contador de fontes trianguladas, botões **`🌀 Órbita`** e **`⏸ Pausar Mapa`**, e escala lateral colorida **`30 dB` a `130 dB`** com marcações em `82 dB` (*Warning*) e `85 dB` (*Critical NR-15*). No modo simulador, clicar no mapa move instantaneamente a fonte virtual.
3. **Sidebar Direita — 3 Blocos Operacionais:**
   - **`🎯 Nó Selecionado`:** nível SPL instantâneo/pico + `dBFS`, selo NR-15, mini-grade (`DoA Mundo`, `DoA Local`, `Freq. Dom.`, `Confiança SRP`), barras de energia em **3 bandas espectrais** (`Graves 80–400 Hz`, `Médios 400–3k Hz`, `Agudos 3k–10k Hz`) e resumo de rede (`Protocolo | pkt/s | Perda %`).
   - **`🎛 Controle Remoto & P2P` + `Broker MQTT 3.1.1`:** seletor de alvo (`Nó Selecionado` via unicast `:5009` ou `Todos os ESP32s` via P2P `:5008`), linha de estado (`Estado | Codec | Ganho | Wi-Fi`), botões **`Pausar/Retomar`**, **`Piscar LED`**, **`Sync LED P2P`**, **`Codec: DET5/DET4`**, ajuste de **`Ganho Pré-ESP (-3 dB / +3 dB)`**, **`Reeleger IDs`** e **`Reiniciar ESP`**, além da caixa **Broker MQTT** mostrando porta `:1883`, clientes conectados, último evento e campo para conectar **`Bridge`** a um broker externo.
   - **`🔌 Fonte de Captura`:** alterna ao vivo entre **`UDP Dual` (`:5005/:5007`)**, **`USB Serial` (`921600 bps`)**, **`Simulador Acústico 2D Multi-Nó`** (com seleção de sinal `voice`/`pulse`/`chirp`, coordenadas `X/Y`, slider `SNR 0..45 dB` e órbita) e **`Pausado / Desconectado`**.

#### C. Aba 2 — Engenharia & Áudio (`#viewEngineering`)
Focada na análise profunda de sinal do nó selecionado:
1. **Barra de Contexto do Nó:** seletor de nó, badge de protocolo ativo (`DET5`/`DET4`), `pkt/s`, `Perda (%)`, `Jitter (ms)`, taxa (`32000 Hz`) e IP de origem.
2. **4 Medidores VU:** barras com RMS, pico e `dBFS` para **`M1 (180° Base)`**, **`M2 (-60° Sup-Esq)`**, **`M3 (+60° Sup-Dir)`** e **`Saída Processada (DSP)`** (mostrando ganho `AGC` e estado `OPEN/CLOSED` do Gate).
3. **Radar Acústico 360° Local PCB (`#radarCanvas`):**
   - Seleciona algoritmo (**`SRP-PHAT`** ou **`GCC-PHAT Linear`**), camadas (`Mapa SRP`, `Calor dB`), modo de calor (`Acumulado` ou `Instantâneo`), botão `Zerar` e campo **`Offset SPL (dB)`**.
   - **Interativo:** clicar em qualquer ângulo do radar trava o **Beamformer** manualmente naquela direção. Exibe escala de cor SPL, leitura sob o cursor, ângulo grande (`tdoaAngle`), confiança (`%`) e metadados físicos (`Δt12`, `Δt13`, `Δt23` em µs, erro residual e `VAD RMS`).
4. **Osciloscópio & Espectro FFT (`#oscCanvas`, `#fftCanvas`):** checkboxes individuais para `M1`, `M2`, `M3`, `DSP`, ganho visual (`1×..16×`), curva `FFT` e sobreposição da curva estimada de **`Ruído`** do denoiser.
5. **Escuta ao Vivo & Gravador 4 Canais `.wav`:**
   - Seleciona **`Canal de Monitoração`**: `Beamformer Direcional + DSP`, `M1 + DSP`, `M2 + DSP`, `M3 + DSP` ou `Estéreo Binaural (M1 Esq / M2 Dir)`.
   - Reprodução via **Navegador** (com controle de volume) ou saída direta nas caixas do servidor Linux (**`aplay`**).
   - Botão **`⏺ GRAVAR 4 CANAIS (.WAV)`** com cronômetro e lista de gravações salvas para download/auditoria.
6. **Rack DSP Completo em Tempo Real:** controles ao vivo para **Beamformer Automático/Manual**, **HPF (`20..500 Hz`)**, **LPF (`1,5..15 kHz`)**, **Noise Gate (`-70..-18 dBFS`)**, **AGC (alvo + ganho máx)**, **Ganho Master (`-12..+24 dB`)**, **Notch 60/120 Hz**, **Soft Limiter (`tanh`)**, **Subtração Espectral STFT** (`Capturar Ruído 1,5 s`, `Limpar Perfil`, `Rastreamento adaptativo contínuo`, `Intensidade`, `Piso Espectral`), **Dereverberação WPE** (liga/desliga + intensidade `0..100%`) e gerenciador de **Perfis DSP em JSON** (salvar, carregar, exportar e importar).

#### D. Modal de Relatórios NR-15 / ISO 45001 (`#reportsModal`)
- Filtros por período: **`Hoje (24h)`**, **`Semanal (7d)`** e **`Mensal (30d)`**.
- Ações: **`Gravar Snapshot Agora`**, **`Exportar CSV`** e **`Imprimir / PDF`**.
- **6 KPIs:** `LAeq Geral Médio`, `Pico Máximo`, `Dose Projetada 8h`, `Exp. Máx Permitida`, `Alertas NR-15` e `Conformidade (85 dBA)`.
- **Gráfico Temporal (`#reportChart`)** + **Tabela de Alertas Recentes** + **Tabela de Histórico Agregado (`Leq` por intervalo)**.

#### E. Configurador Visual da Planta do Galpão (`/config_room.html`)
- **Toolbar superior:** ferramentas **`Selecionar / Mover [V]`**, **`Obstáculo [R]`**, **`Parede [L]`**, trava de grade **`Grade 0,1 m`**, **`Desfazer`** e **`Salvar no Servidor`** (`/api/room`).
- **Dimensões do Ambiente:** `Largura X (m)`, `Comprimento Y (m)` e **`Altura Típica da Fonte Sonora Z (m)`** (`source_z`).
- **Gerenciamento de Nós:** botão `+ Novo Nó` e cartão individual para cada nó permitindo editar coordenadas **`X, Y, Z (m)`**, **Montagem (`Horizontal (Deitada)` ou `Vertical (Em pé)`)**, **Modo (`360°` ou `180° Apenas Frente ±90°`)** e slider de **Orientação (`0°..359°`)**.
- **Listas de Obstáculos/Máquinas e Paredes/Barreiras:** desenha diretamente sobre o Canvas `#roomCanvas` com HUD de coordenadas em tempo real.

---

### 7.2. Aplicativo Android (`app/` — Kotlin / Jetpack Compose)

Projeto em Kotlin/Compose com tema escuro industrial e barra superior fixa (**`StatusHeader`**) exibindo nome do sistema (`BACKSENSE 2.0`), estado (`BACKSENSE ONLINE` / `CONECTANDO...` / `MODO OFFLINE` / `DESCONECTADO`), botão **Pausar/Retomar escuta** e botão **Online/Offline** (que preserva leituras e histórico em cache local quando ativado). Possui **4 abas** na barra inferior:

1. **Aba `Decibelímetro` (`SoundDashboardScreen.kt`):**
   - **Card de Descoberta/Conexão:** quando desconectado ou buscando automaticamente na rede Wi-Fi, mostra `"Procurando BackSense 2.0 na rede..."` (escutando beacon `BSSR :5008`) ou `"BackSense 2.0 não encontrado em <IP>:<porta>"`, com botões **`Procurar IP`** (aciona descoberta UDP `BSSR` imediata) e **`Ajustar IP`**.
   - **Banner de Alerta Crítico:** aparece quando há alertas não reconhecidos, abrindo a aba de Alertas ao toque.
   - **Medidor Circular (`SoundMeterGauge`):** exibe decibelímetro em tempo real com cor dinâmica por faixa normativa, além de mínimo, máximo, pico e **Leq equivalente**.
   - **Card `BACKSENSE 2.0 • MULTI-NÓ & NR-15`:** quando conectado ao servidor real, exibe contagem de nós online, **`DOSE NR-15 (8h)`**, **`LIMITE EXPOSIÇÃO`**, estatísticas de resiliência (`FEC` e `NACK` recuperados), coordenadas da **Triangulação 2D** (`X, Y` e confiança `%`), **seletor de foco (`GLOBAL`, `Nó A`, `Nó B`, ...)** e bloco **`CONTROLE REMOTO • ALVO`**:
     - Exibe pares `P2P`, clientes `MQTT`, codec ativo, ganho e `RSSI (dBm)`.
     - Botões de ação: **`Pausar / Retomar`**, **`Piscar LED`**, **`Sync P2P`**, **`Codec: DET5/DET4`**, **`Ganho -3dB`**, **`Ganho +3dB`**, **`Reeleger IDs P2P`** e **`Reiniciar ESP`** (com diálogo de confirmação).
   - **Gráfico de Onda (`NoiseWaveChart`), Escala de Níveis Acústicos** (5 faixas normativas destacando a categoria atual) e botão **`Zerar Min / Max / Leq da Sessão`**.

2. **Aba `Histórico dB` (`NoiseHistoryScreen.kt`):**
   - Gráfico de onda acústica expandido com os últimos pontos da sessão.
   - Bloco **`TESTE DE CALIBRAÇÃO DO CIRCUITO`**: campo numérico + botão **`Injetar`** permitindo simular manualmente valores em dB na interface antes mesmo de conectar o hardware.
   - Tabela **`REGISTRO DE AMOSTRAS DE RUÍDO`** com horário, valor em `dB(A)` e código de cor por gravidade.

3. **Aba `Alertas` (`NoiseAlertsScreen.kt`):**
   - Contador de picos não reconhecidos e botão **`Limpar`**.
   - Lista cronológica detalhada de alertas NR-15 (vindos do cálculo local, `/api/reports` ou tópico MQTT `backsense/nr15/alerts`), com selo `ATIVO`/`RECONHECIDO` e botão **`Reconhecer`** individual.

4. **Aba `Ajustes ESP32` (`Esp32SettingsScreen.kt`):**
   - **Calibração de Sensibilidade do Microfone:** slider **`Offset de Ganho (-10.0 a +10.0 dB)`**.
   - **Limiares de Alerta de Ruído:** sliders para **Limiar de Aviso (`55..85 dB`)** e **Limiar Crítico NR-15 (`75..105 dB`)**, switch **Vibração ao Notificar** e botão **`Disparar Teste de Push (89 dB)`** (solicitando permissão `POST_NOTIFICATIONS` no Android 13+).
   - **Servidor BackSense 2.0 (`WebSocket & MQTT`):** campos **Nome do Sistema**, **Nó Monitorado (`GLOBAL` ou `Nó A`...)**, **IP do Servidor PC**, **Porta WS (`8080`)**, **Porta MQTT (`1883`)**, botão **`Procurar Servidor na Rede (Auto-IP)`**, switch **`Descoberta Automática de IP (UDP :5008)`**, switch **`Conectar via Broker MQTT Direto (:1883)`** (alterna entre WebSocket `:8080` e cliente TCP MQTT 3.1.1 nativo), switch **`Modo Simulação Local (Sem Servidor)`** e botão **`Salvar Configurações`**.
   - **Log de Pacotes Acústicos:** console monoespaçado em tempo real exibindo eventos `[AUTO-IP]`, `[WS]`, `[MQTT]`, `[CTRL->...]`, `[BS2 ...]` e botão de limpeza.

---

## 8. Cenários de Aplicação (Slides 9 e 10)

A combinação de **localização direcional/2D-3D**, **limpeza sonora (Beamforming + WPE + Denoiser)**, **rede resiliente/MQTT** e **histórico SQLite/WAV** permite adaptar a mesma plataforma a **8 cenários práticos**:

1. **Segurança do Trabalho & NR-15 (Indústria):** Mapa de exposição 24/7 em galpões metalúrgicos, prensas e linhas de montagem com `dB(A)` e `Leq` contínuos; gera histórico em SQLite e alertas automáticos (`>= 82 / 85 dB`) para exigir EPI e orientar rodízio de postos.
2. **Manutenção Preditiva de Máquinas:** A triangulação aponta exatamente qual equipamento elevou o ruído (rolamentos, impactos mecânicos), enquanto o **Beamformer** direcionado à máquina permite escuta remota limpa de vazamentos de ar comprimido, vapor ou cavitação sem parar a produção.
3. **Segurança Patrimonial e Perimetral:** Detecção direcional de quebra de vidros, cortes em cercas, arrombamentos, disparos ou drones no perímetro; via **MQTT** (`backsense/telemetry`), pode disparar alarmes ou apontar **câmeras PTZ** automaticamente para o azimute/coordenada exata.
4. **Cidades Inteligentes e Poluição Sonora:** Fiscalização de obras, avenidas, casas noturnas e zonas silenciosas (hospitais/escolas) diferenciando a origem por ângulo e registrando evidências `.wav` datadas junto ao nível `Leq`.
5. **Monitoramento de Fauna e Bioacústica:** Rastreamento não-invasivo da direção e deslocamento de aves, primatas, anfíbios e mamíferos sem coleiras; o **Beamformer + WPE** filtram vento difuso e eco de copas, gravando vocalizações limpas em `.wav` para pesquisa.
6. **Proteção Ambiental e Crimes Florestais:** Alerta contra desmatamento e caça ao detectar motosserras, caminhões em trilhas fechadas e disparos em reservas, enviando o vetor/coordenada imediata para equipes em campo pelo Painel Web, App Android ou broker MQTT central.
7. **Pecuária de Precisão e Bem-Estar Animal:** Monitora padrões vocais em galpões de aves, suínos e bovinos (tosse respiratória, agitação ou falha térmica em ventiladores/exaustores) e vigilância rural noturna contra predadores em currais.
8. **Infraestruturas Críticas e Ensino:** Localiza zumbidos anormais/descargas parciais em subestações e transformadores ou falhas em racks e *chillers* de datacenters; no ensino e arquitetura, serve como bancada aberta para diagnóstico de reflexões em auditórios/estúdios e experimentos de DSP, TDOA e IoT.

---

## 9. Glossário Completo de Termos e Siglas dos Slides

### 9.1. Hardware & Eletrônica

| Termo / Sigla | Significado | Como Funciona no BackSense v2.0 |
| :--- | :--- | :--- |
| **`ESP32-S3-DevKitC-1 N16R8`** | Placa com microcontrolador Xtensa LX7 dual-core (16 MB Flash, 8 MB PSRAM, Wi-Fi 2,4 GHz e instruções SIMD/FPU). | Cérebro de cada nó sensor: captura 3 microfones via I2S+DMA no Core 1 e gerencia Wi-Fi, UDP, P2P e MQTT no Core 0. |
| **`INMP441`** | Microfone **MEMS** (*Micro-Electro-Mechanical Systems*) digital omnidirecional com saída I2S de 24 bits. | Cada PCB usa 3 unidades em triângulo equilátero de `120 mm`, dispensando amplificadores e conversores ADC analógicos externos. |
| **`I2S` (`Inter-IC Sound`)** | Barramento serial síncrono padrão para áudio digital (`BCLK` clock de bits, `WS` seleção de canal esq/dir, `SD` dados). | Dois controladores atuam sincronizados: `I2S0` (Master) lê `M1` e `M2` em `GPIO6`; `I2S1` (Slave) lê `M3` em `GPIO7`. |
| **`DMA` (`Direct Memory Access`)** | Acesso direto à memória sem intervenção da CPU amostra por amostra. | Transfere blocos contínuos de 240 amostras do I2S direto para RAM em background, garantindo amostragem exata a `32 kHz`. |
| **FreeRTOS Dual-Core** | Sistema operacional de tempo real embarcado gerenciando tarefas nos núcleos `Core 0` e `Core 1`. | Separa o processamento crítico de áudio (`Core 1`) das oscilações de latência da pilha de rede (`Core 0`) via fila (`audio_queue`). |
| **PCB face simples (`B.Cu`, `150 × 200 mm`)** | Placa de circuito impresso com trilhas de cobre apenas em uma face (sem vias nem furos metalizados). | Reduz custo e permite fabricação rápida a laser + corrosão mantendo plano de terra dedicado para blindagem RF. |
| **Compensação de offset `M3`** | Ajuste automático de pequeno atraso diferencial do 3º microfone (`DATA_B`). | Corrige diferenças microscópicas entre cápsulas e barramentos (`<= 65 µs`) para não enviesar o ângulo DoA. |
| **Botão `BOOT` (`GPIO 0`)** | Botão físico padrão na placa DevKit do ESP32-S3 conectado ao pino `GPIO 0`. | Toque curto dispara sincronia de pisca-LED em P2P; pressão `>= 1,2 s` pausa/retoma todos os nós em rede P2P. |
| **`RGB_BUILTIN` / *Zero-Noise Hardware*** | LED RGB endereçável onboard da placa DevKit mantido desligado por padrão. | Evita brilho incômodo no campo/galpão e evita chaveamento extra de corrente na linha `3V3`, piscando só quando comandado. |
| **`TxCanceller` / Notch Wi-Fi** | Filtros rejeita-faixa (*Notch*) sintonizados na frequência dos pacotes Wi-Fi (`133,33 Hz` e harmônicos). | Anulam interferência eletromagnética cíclica causada pelas rajadas de transmissão Wi-Fi na alimentação dos microfones. |

### 9.2. Acústica, TDOA & Localização Espacial

| Termo / Sigla | Significado | Como Funciona no BackSense v2.0 |
| :--- | :--- | :--- |
| **`TDOA` (*Time Difference of Arrival*)** | Diferença no tempo de chegada de uma mesma onda sonora entre microfones separados. | Um som vindo de lado atinge um microfone antes dos outros (até `~350–450 µs` na placa de `120 mm`), revelando a direção da fonte. |
| **`DoA` (*Direction of Arrival*)** | Ângulo estimado de chegada da fonte sonora (`DoA Local` relativa à placa e `DoA Mundo` na planta baixa). | Define o apontamento dos feixes no Mapa 2D, no Radar Polar e o foco do Beamformer. |
| **`GCC-PHAT`** | *Generalized Cross-Correlation with Phase Transform*. | Normaliza a amplitude das frequências para medir o atraso puro entre um par de microfones; disponível no painel como alternativa ao SRP-PHAT. |
| **`SRP-PHAT`** | *Steered Response Power with Phase Transform*. | Testa todas as `360` direções possíveis e soma a energia coerente dos 3 pares ao mesmo tempo — algoritmo padrão muito mais robusto a ecos. |
| **`srp_polar`** | Vetor polar resumido de energia SRP em `72` setores de `5°`. | Exibido como mapa polar no Radar da Web e usado pelo Consenso Global 2D na planta baixa. |
| **`MSC` (Coerência Espectral)** | *Magnitude-Squared Coherence* (medida de correlação em cada frequência entre microfones). | Rejeita frequências dominadas por ruído difuso/eco sem direção clara antes do cálculo PHAT. |
| **Efeito Haas / Precedência Intra-Bloco** | Fenômeno psicoacústico onde o primeiro som a chegar determina a localização percebida. | Com **subjanelas de Welch**, o servidor prioriza os primeiros milissegundos de cada evento sonoro para localizar a onda direta antes dos ecos. |
| **`is_reverb_tail`** | Detector de cauda de reverberação. | Quando detecta queda de energia típica de eco residual, reduz o ganho do **Filtro de Partículas** (`96` partículas) para o ângulo não "escorregar". |
| **Montagem Horizontal vs. Vertical 3D** | Orientação física da PCB (`ArrayMount::Horizontal` vs. `Vertical`) com cotas **`Z`** e `source_z`. | Na vertical (parede/poste), varre **`27` elevações (`-65°` a `+65°`)** e azimute frontal (`±90°`), preservando a triangulação 3D mesmo quando o nó e a fonte têm alturas diferentes. |
| **Modo `180°` Frontal vs. `360°`** | Abertura angular de busca/exibição do nó. | Em paredes ou cantos, o modo `180°` bloqueia explicitamente sons vindos pelas costas da placa, evitando reflexões falsas atrás do sensor. |
| **Filtro de Visada Direta (`LOS`)** | *Line of Sight*: checagem geométrica contra obstáculos e paredes desenhados na planta baixa. | Quando há alternativas sem obstrução, descarta interseções cuja linha reta atravessa uma parede ou máquina bloqueadora. |
| **Consenso Global 2D (`3+` nós)** | Verificação cruzada dos mapas `srp_polar` inteiros na grade da sala (`CONSENSUS_GATE_M = 0,60 m`). | Elimina "fontes fantasma" que surgem se 1 nó travar numa reflexão especular de parede enquanto outros 2 apontam a fonte real. |
| **Rastreador `α-β` com Huber** | Filtro preditivo de posição + velocidade ponderado por função robusta de Huber. | Suaviza tremor visual no mapa e amortece saltos anômalos (`> 0,50 m`) de picos espúrios. |
| **`ILD` (*Interaural Level Difference*)** | Diferença de nível/atenuação sonora por distância/direção. | Modelada no simulador 2D/3D integrado e disponível na monitoração estéreo binaural (`M1 Esq / M2 Dir`). |

### 9.3. Processamento de Áudio DSP & WPE

| Termo / Sigla | Significado | Como Funciona no BackSense v2.0 |
| :--- | :--- | :--- |
| **`DSP` (*Digital Signal Processing*)** | Processamento digital de sinais de áudio em software/firmware. | Engloba filtros do ESP32-S3 e o rack em tempo real do servidor Rust (`dsp.rs` + `dereverb.rs`). |
| **Beamformer `DAS`** | *Delay-and-Sum Beamforming*: conformação de feixe por alinhamento temporal e soma. | Atrasa os canais `M1, M2, M3` para somar em fase apenas o som da direção desejada e atenuar outras direções. |
| **Pós-filtro de Zelinski** | Filtragem espacial pós-beamformer baseada na coerência cruzada dos microfones. | Aplica atenuação espectral dinâmica em ruídos difusos fora do eixo, somando `~13 dB` extras de rejeição de fundo. |
| **Dereverberação `WPE` (`RLS` online)** | *Weighted Prediction Error* resolvido com mínimos quadrados recursivos (**RLS**) por sub-banda **STFT**. | Estima e subtrai ecos tardios (`> 16 ms`, `D = 2`, `L = 16` taps, `α = 0,995`) limpando a fala e impactos em galpões reverberantes. |
| **`STFT`** | *Short-Time Fourier Transform* (Transformada de Fourier de Curta Duração). | Divide o áudio em janelas sobrepostas (`512` amostras, passo `256`) para operar em sub-bandas no WPE, no Denoiser e no gráfico FFT. |
| **Denoiser **Ephraim-Malah** + **Martin-Doblinger** (`Min. Stat.`)** | Subtração espectral MMSE de Ephraim-Malah alimentada pelo estimador de piso de ruído *Minimum Statistics* de Martin-Doblinger. | Limpa ruído contínuo de máquinas/ventiladores (capturado em `1,5 s` ou rastreado continuamente) sem gerar o som metálico típico de supressores simples. |
| **`HPF` / `LPF` / `Notch`** | Filtros Passa-Alta (*High-Pass*), Passa-Baixa (*Low-Pass*) e Rejeita-Faixa (*Notch*). | Removem graves indesejados (`HPF`), chiados agudos (`LPF`) e zumbido elétrico de `60/120 Hz` (`Notch`). |
| **`Noise Gate` / `AGC` / `Soft Limiter (tanh)`** | Porta de ruído, Controle Automático de Ganho e Limitador suave por tangente hiperbólica. | Silencia trechos abaixo do limiar, nivela o volume para escuta confortável e impede distorção abrupta em picos extremos. |

### 9.4. Normas, Métricas & Persistência

| Termo / Sigla | Significado | Como Funciona no BackSense v2.0 |
| :--- | :--- | :--- |
| **`dBFS` vs. `dB(A)` SPL (`IEC 61672`)** | `dBFS`: decibéis digitais abaixo do fundo de escala (`<= 0`). `dB(A)` SPL: pressão sonora ponderada pela curva A da norma IEC 61672. | O servidor filtra o áudio com a curva **A (IEC 61672)** e soma o `Offset SPL` calibrado da sala para converter `dBFS` em `dB(A)` real de segurança do trabalho. |
| **`NR-15` (Fator de Dobra `Q = 5`) & `ISO 45001`** | Norma Regulamentadora 15 (Brasil — limite `85 dB(A)`/8h, tempo cai à metade a cada `+5 dB`) e norma internacional de SST. | Calcula **Dose 8h (%)**, **Tempo Máximo de Exposição** e dispara alertas **`WARNING >= 82 dB`** e **`CRITICAL >= 85 dB`**. |
| **`Leq` / `LAeq`** | Nível Sonoro Contínuo Equivalente (e ponderado em A). | Calculado no SQLite (`backsense.db`) e no Android por média energética logarítmica para refletir a energia acústica real no período. |
| **`SQLite` (`backsense.db`) + `.wav` 4 canais** | Banco relacional embarcado em arquivo único + gravação de áudio multicanal sem perdas. | Salva série histórica, alertas e gera gravações `.wav` (`M1, M2, M3, DSP`) com remendo retroativo se pacotes NACK chegarem após o bloco original. |
| **`VAD` / `SNR` / Banda `80–400`, `400–3k`, `3k–10k Hz`** | *Voice Activity Detection* (nível de atividade sonora), Relação Sinal-Ruído e subdivisão Graves/Médios/Agudos. | Auxiliam no diagnóstico visual de máquinas (ex.: vazamentos têm energia alta nos Agudos; motores em Graves/Médios). |

### 9.5. Redes, Protocolos & IoT

| Termo / Sigla | Significado | Como Funciona no BackSense v2.0 |
| :--- | :--- | :--- |
| **`DET5` / `DET4` (`DET3` legado)** | Protocolos binários de áudio do BackSense sobre UDP `:5005`. | `DET5`: IMA-ADPCM 4:1 (`384 B`); `DET4`: PCM 16-bit (`1455 B`), alternáveis ao vivo. `DET3`: formato inicial sem cabeçalho estendido. |
| **`IMA-ADPCM` 4:1** | *Adaptive Differential Pulse-Code Modulation* com passo adaptativo (4 bits por amostra). | Reduz em `4×` o tráfego Wi-Fi mantendo fidelidade de fase para o TDOA. |
| **`FEC4` (Paridade XOR)** | *Forward Error Correction* por operação lógica XOR entre pacotes consecutivos. | Recupera 1 pacote perdido instantaneamente no receptor sem precisar retransmitir. |
| **`BSNK` (`NACK :5009`) + Jitter Buffer + `PLC`** | Solicitação negativa de retransmissão + fila de reordenação + *Packet Loss Concealment*. | Recupera perdas em rajada usando o buffer circular do ESP32; se ainda faltar bloco, suaviza bidirecionalmente sem estalos. |
| **`BSST` (`12 B`)** | Pacote de status/heartbeat a cada `500 ms` na porta `:5005`. | Mantém nós pausados online no mapa/app e reporta codec, ganho, RSSI e pares P2P. |
| **`BSID` & `BSCM` (P2P `:5008`/`:5009`)** | Pacotes binários de eleição distribuída de IDs por MAC (`BSID`) e comandos (`BSCM`). | Permitem auto-organização `Nó A/B/C` entre ESPs e ações P2P sincronizadas (botão BOOT, Web ou App). |
| **`BSSR` (Auto-IP `:5008`)** | Beacon UDP de `10 B` anunciando IP do servidor e portas (`udp`, `mqtt`, `web`) a cada `2 s`. | ESP32-S3 e App Android escutam `BSSR` para localizar o servidor automaticamente na rede Wi-Fi. |
| **`MQTT 3.1.1` / `esp-mqtt` / `LWT` / `Bridge` / `cmd_seq`** | Protocolo leve Pub/Sub sobre TCP `:1883`, cliente nativo ESP-IDF, *Last Will and Testament*, ponte corporativa e sequenciador de comandos. | Broker embutido no servidor elimina Mosquitto externo; `LWT` avisa quedas abruptas; `cmd_seq` evita execução duplicada em ponte/P2P; facilita integração externa (ex.: apontar câmeras **`PTZ`** *Pan-Tilt-Zoom*). |

### 9.6. Software, Frameworks & Portabilidade

| Termo / Sigla | Significado | Como Funciona no BackSense v2.0 |
| :--- | :--- | :--- |
| **Rust (`Axum` + `Tokio`)** | Linguagem de sistemas com segurança de memória, servidor HTTP/WS (`Axum`) e runtime assíncrono (`Tokio`). | Processa múltiplos fluxos de `32 kHz`, FFTs/SRP-PHAT/WPE, SQLite e Broker MQTT em paralelo com baixíssima latência e consumo mínimo de CPU. |
| **Kotlin / Jetpack Compose + WebSocket** | Linguagem oficial Android, UI declarativa e canal TCP bidirecional contínuo (`/ws/telemetry`). | Entrega dashboard, controle remoto e alertas nativos no celular em tempo real via WebSocket (`:8080`) ou MQTT direto (`:1883`). |
| **`BackSense_Pendrive/` (`musl` + `gnullvm`)** | Pacote executável portátil independente de compilador Rust instalado. | Contém binários autônomos para Windows e Linux prontos para rodar direto do pendrive em qualquer notebook da equipe/banca. |

---

## 10. Guia Prático para o Grupo de Apresentação (Roteiro + Banca)

### 10.1. Roteiro Slide a Slide (Sugestão de Fala Rápida)

- **Slide 1 (Capa):** Apresentar o **BackSense v2.0** — evolução de um detector simples para uma plataforma completa de monitoramento acústico direcional multi-nó em tempo real com localização 2D/3D, limpeza sonora DSP+WPE, barramento MQTT 3.1.1 e conformidade NR-15.
- **Slide 2 (Equipe):** Destacar a divisão multidisciplinar entre eletrônica/embarcados/servidor (João), mobile e site institucional (Leonan e Deborah), UI/UX e gabinete 3D (Matheus e Giulia) e documentação/calibração/gestão (Luan).
- **Slide 3 (Problema vs. Solução):** Enfatizar a dor real: decibelímetro comum só mostra um número e não aponta de onde vem o som nem grava evidências; em galpões com eco, sensores simples erram o ângulo. Mostrar como cada linha da tabela do BackSense v2.0 resolve exatamente essa limitação.
- **Slide 4 (Hardware ESP32-S3):** Explicar o triângulo equilátero de `120 mm` com `3× INMP441` digitais na PCB face simples (`0 vias, 0 jumpers`), o processamento Dual-Core (`Core 1` no I2S+DMA `32 kHz`, `Core 0` na rede), a escolha de montagem **Horizontal `360°/180°`** ou **Vertical `180°` 3D**, e o modo *Zero-Noise* (LED desligado por padrão, botão `BOOT` para P2P).
- **Slide 5 (Arquitetura):** Seguir a leitura da esquerda para a direita no slide: **Nó ESP32** → **Duas Vias de Rede** (Áudio UDP resiliente `:5005/:5009` + Controle P2P/Auto-IP `:5008` e MQTT `:1883`) → **Servidor Rust `07_BackSense`** (DoA + Planta 2D/3D + DSP/WPE + NR-15/SQLite) → **Painel Web `:8080` e App Android**.
- **Slide 6 (Localização 2D/3D):** Destacar que **SRP-PHAT + Coerência MSC + Efeito Haas + `is_reverb_tail`** tratam o eco dentro de cada nó, enquanto **Visada Direta (LOS) + Consenso Global 2D (3+ nós) + Tracker α-β** eliminam fontes fantasma no mapa e contemplam **alturas `Z`** na montagem vertical 3D.
- **Slide 7 (DSP, WPE e NR-15):** Explicar os 5 blocos de limpeza (**Beamformer + Zelinski → EQ → WPE → Denoiser STFT → Gate/AGC/Limiter**) e conectar com a entrega prática: ouvir claramente uma única máquina/voz no meio do ruído e registrar **Dose 8h NR-15 (Q=5)** em SQLite + **`.wav` de 4 canais**.
- **Slide 8 (Rede Resiliente, P2P, MQTT & Testes):** Mostrar que o sistema aguenta Wi-Fi real congestionado (`DET5` 4:1, `FEC4` XOR, `BSNK` NACK, Jitter Buffer + PLC), tem **descoberta automática (`BSID` P2P e `BSSR` Auto-IP)**, embarca **Broker MQTT 3.1.1 próprio** sem depender de Mosquitto, e é validado por suíte automatizada (**66 testes Rust nos slides — atualmente 67 — mais 11 testes no Android**).
- **Slides 9 e 10 (Cenários de Uso):** Mostrar a versatilidade sem mudar o hardware: trocando a planta baixa no `/config_room.html` e integrando via MQTT, o mesmo equipamento atende **Indústria/NR-15**, **Manutenção Preditiva**, **Segurança/PTZ**, **Cidades Inteligentes**, **Fauna/Bioacústica**, **Crimes Florestais**, **Pecuária** e **Subestações/Datacenters/Ensino**.
- **Slide 11 (Encerramento):** Agradecer e deixar o Painel Web + App Android abertos para demonstração prática ao vivo.

### 10.2. Perguntas Frequentes da Banca (Respostas Prontas)

1. **"Por que usar 3 microfones digitais INMP441 em triângulo em vez de 2 microfones?"**  
   Com apenas 2 microfones em linha há ambiguidade frente-trás (um som a `+30°` tem o mesmo atraso de `-30°` espelhado). O triângulo equilátero de `120 mm` resolve `360°` completos sem ambiguidade, fornece 3 pares redundantes para o **SRP-PHAT** e permite conformação de feixe (**Beamforming + Zelinski**) em qualquer direção.
2. **"Por que escolher Rust no servidor em vez de manter apenas Python?"**  
   Processar múltiplos fluxos simultâneos a `32 kHz` (FFTs do SRP-PHAT, matriz RLS do WPE por sub-banda STFT, Beamforming, Denoiser, Broker MQTT 3.1.1, WebSocket e SQLite em tempo real) com baixíssima latência e uso mínimo de CPU exige código nativo compilado e seguro em concorrência, além de permitir compilar um único executável portátil para rodar direto do pendrive.
3. **"Se um pacote Wi-Fi se perder, o cálculo do ângulo TDOA não quebra?"**  
   Não. Primeiro a paridade **`FEC4` (XOR)** reconstrói pacotes isolados instantaneamente; se vários se perderem em rajada, o servidor pede retransmissão seletiva via **`BSNK` (`:5009`)** lendo do buffer circular no ESP32 sem travar o I2S, e em última instância o **Jitter Buffer + PLC** preenche a lacuna mantendo o fluxo contínuo. Além disso, o protocolo **`DET5` (ADPCM 4:1)** reduz em 4× o tráfego de rede preservando a fase.
4. **"Como o sistema evita apontar para o eco de uma parede em um galpão fechado?"**  
   Em duas camadas: dentro de cada nó, usamos **coerência espectral (MSC)**, **efeito Haas/Welch** (priorizando os primeiros milissegundos do som direto) e detector **`is_reverb_tail`** no filtro de partículas; no galpão multi-nó, usamos **Visada Direta (LOS)** contra paredes cadastradas e o **Consenso Global 2D (3+ nós)**, que rejeita cruzamentos fantasma. Para o áudio ouvido, o **WPE online** remove a cauda reverberante tardia.
5. **"Se precisarmos rodar o servidor em outro notebook na hora da apresentação, precisa regravar o IP nos ESP32 e digitar tudo no celular?"**  
   Não. O servidor vem empacotado com executáveis autônomos no pendrive (`BackSense_Pendrive/`) e anuncia automaticamente seu IP e portas via beacon UDP **`BSSR` (`:5008`)** a cada `2 s`. Tanto o firmware ESP32-S3 quanto o App Android detectam o servidor automaticamente na mesma rede Wi-Fi.
6. **"Qual a diferença entre `dBFS` e `dB(A)` SPL mostrados no sistema?"**  
   `dBFS` é a escala digital interna (`<= 0 dBFS`, onde `0` é o limite numérico de 16/24 bits). Para relatórios ocupacionais NR-15, aplicamos o filtro de ponderação **A (IEC 61672)** e somamos o `Offset SPL` calibrado do microfone/sala para obter **`dB(A)` SPL** equivalente a um decibelímetro comercial.
7. **"Qual é a diferença entre usar WebSocket `:8080` e MQTT `:1883` no App Android?"**  
   Pelo **WebSocket `:8080`**, o app recebe o snapshot completo a alta taxa e histórico REST `/api/reports` direto do servidor Web. Pelo **MQTT Direto `:1883`**, o app atua como um cliente IoT nativo inscrito nos tópicos `backsense/#` (inclusive se houver um broker corporativo externo em bridge), recebendo telemetria, status `LWT`, alertas NR-15 e enviando comandos P2P pelo mesmo protocolo usado pelos ESP32-S3.
8. **"Como o BackSense calcula a média do ruído ao longo de horas no relatório NR-15?"**  
   Em decibéis, uma média aritmética comum está fisicamente errada porque `dB` é escala logarítmica. O servidor e o App calculam **`Leq`** convertendo cada leitura de volta para energia linear ($10^{L/10}$), tirando a média da energia e aplicando $10 \cdot \log_{10}(\dots)$, exatamente como exigido pela **NR-15 / ISO 45001**.

