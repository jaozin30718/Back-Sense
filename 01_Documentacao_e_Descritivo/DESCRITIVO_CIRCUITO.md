# Descritivo Técnico do Circuito Eletrônico — Detector Acústico

Este documento descreve detalhadamente o circuito eletrônico implementado nos arquivos [Detector.kicad_sch](../02_Diagramas_e_Projeto_KiCad/Projeto_KiCad/Detector.kicad_sch) e [Detector.kicad_pcb](../02_Diagramas_e_Projeto_KiCad/Projeto_KiCad/Detector.kicad_pcb), bem como a relação com a arquitetura estendida da Revisão 5 ([circuito_rev5.pdf](./circuito_rev5.pdf)).

---

## 1. Blocos Funcionais do Circuito

1. **Unidade de Controle e Conectividade (`U1`):** placa de desenvolvimento **ESP32-S3-DevKitC-1 N16R8** (SoC dual-core Xtensa LX7 com FPU, Wi-Fi 2,4 GHz e dois controladores I2S independentes `I2S0` e `I2S1`).
2. **Arranjo Acústico (`M1`, `M2`, `M3`):** três módulos **INMP441** (microfones MEMS digitais I2S de 24 bits), alimentados por barramento filtrado `/MIC_3V3`.
3. **Filtragem de Alimentação (`FB1` + Banco de Capacitores):** *Ferrite Bead* **MI0805K601R-10** (`600 Ω @ 100 MHz`) associada a capacitores bulk e de desacoplamento (`100 µF`, `10 µF`, `4,7 µF` e `100 nF`).
4. **Condicionamento do Barramento I2S (`R1`–`R4`):** resistores série de amortecimento (`22 Ω`) nas linhas de clock (`BCLK`, `WS`) e resistores pull-down (`100 kΩ`) nas linhas de dados (`DATA_A`, `DATA_B`).
5. **Seção LoRa 915 MHz (Reserva Mecânica na PCB Atual / Conceitual na Rev. 5):** footprints para módulo **XL1276-P01 (`U2`)**, antena (`AE1`), `FB2`, capacitores (`C5, C6, C8, C9`) e pontos de teste (`TP1..TP4`). Na PCB atual em face simples `B.Cu`, os pinos de dados SPI/controle de `U2` e `FB2` estão isolados (sem conexão ao ESP32-S3) para eliminar a necessidade de vias ou jumpers; apenas os pinos de aterramento (`GND`) e a trilha RF `U2-1 -> AE1-1` estão conectados na placa.

---

## 2. Diagrama de Conexões e Topologia I2S Dual

```mermaid
flowchart LR
    V3["+3V3 (U1 J1_1, J1_2)"] --> C1["C1 10 µF -> GND"]
    V3 -->|"FB1 (MI0805K601R-10)"| MIC3V3["/MIC_3V3"]
    MIC3V3 --> DECOUP["C2 100µF | C3 10µF | C4 4,7µF | C7,C10,C11 100nF -> GND"]

    ESP["ESP32-S3 U1"] -->|"GPIO4 (J1_4)"| R1["R1 22 Ω"] --> BCLK["/BCLK"]
    ESP -->|"GPIO5 (J1_5)"| R2["R2 22 Ω"] --> WS["/WS"]

    BCLK & WS --> M1["M1 INMP441 (L/R=GND -> Left)"]
    BCLK & WS --> M2["M2 INMP441 (L/R=/MIC_3V3 -> Right)"]
    BCLK & WS --> M3["M3 INMP441 (L/R=GND -> Left)"]

    M1 -->|"SD"| DATAA["/DATA_A (GPIO6 / J1_6)"]
    M2 -->|"SD"| DATAA
    DATAA --> R3["R3 100 kΩ -> GND"]

    M3 -->|"SD"| DATAB["/DATA_B (GPIO7 / J1_7)"]
    DATAB --> R4["R4 100 kΩ -> GND"]
```

### 2.1. Pinagem Conectada do ESP32-S3 (`U1`) na PCB Atual

| Pino Físico (Header `U1`) | Função no ESP32-S3 | Net na PCB | Destino / Função |
| :---: | :--- | :--- | :--- |
| `J1_1`, `J1_2` | `+3V3` | `+3V3` | Entrada do filtro `FB1` e capacitor `C1` (`10 µF`) |
| `J1_4` | `GPIO4` | `Net-(U1-GPIO4)` | Passa por `R1 (22 Ω)` → barramento `/BCLK` (Master I2S0 Out + Slave I2S1 In) |
| `J1_5` | `GPIO5` | `Net-(U1-GPIO5)` | Passa por `R2 (22 Ω)` → barramento `/WS` (Master I2S0 Out + Slave I2S1 In) |
| `J1_6` | `GPIO6` | `/DATA_A` | Entrada I2S0 `SD`: multiplexa `M1` (Left) e `M2` (Right); pull-down `R3 (100 kΩ)` |
| `J1_7` | `GPIO7` | `/DATA_B` | Entrada I2S1 `SD`: recebe `M3` (Left); pull-down `R4 (100 kΩ)` |
| `J1_22`, `J3_1`, `J3_21`, `J3_22` | `GND` | `GND` | Plano de terra contínuo na face `B.Cu` |

> [!NOTE]
> **Multiplexação I2S e orientação M1 / M2 / M3:**
> - **Na PCB (vista Top / lado dos componentes):** `M1` está no topo (`X=82,3 mm; Y=26,2 mm`; `L/R=GND`), `M2` na esquerda/oeste (`X=21,1 mm; Y=131,7 mm`; `L/R=/MIC_3V3`) e `M3` na direita/leste (`X=142,3 mm; Y=130,1 mm`; `L/R=GND`).
> - **Na vista frontal pela face do cobre (`B.Cu`) / posicionamento do usuário:** ao virar a placa com os microfones voltados ao ambiente (ou observando pela face da solda), `M1` fica no Topo (`0°`), `M2` fica à Direita (`+120°`, `X=142,3 mm` nas coordenadas de `gui_detector.py` e `servidor_teste_detector.py`) e `M3` fica à Esquerda (`-120°`, `X=21,1 mm`), mantendo total coerência entre o firmware, os algoritmos TDOA do PC e o Guia Visual de Soldagem.
> - **Nota sobre `circuito_rev5.tex`:** o diagrama lógico Revisão 5 (`circuito_rev5.pdf`) inclui ainda o mapeamento SPI/controle sugerido caso o LoRa `XL1276-P01` venha a ser interligado em uma revisão futura de placa dupla face (`GPIO12=SCK`, `GPIO11=MOSI`, `GPIO13=MISO`, `GPIO10=NSS`, `GPIO9=RST`, `GPIO14=DIO0`, `GPIO8=DIO1`).

---

## 3. Justificativa de Projeto dos Componentes Analógicos/Passivos

- **Resistores Série `R1` e `R2` (`22 Ω`):** colocados junto à saída de `GPIO4` e `GPIO5` para amortecer reflexões de borda rápida (ringing/overshoot) nas trilhas longas de clock compartilhado (`BCLK` de `32 kHz × 64 = 2,048 MHz` e `WS` de `32 kHz`), reduzindo EMI irradiada sobre o barramento analógico/RF.
- **Resistores Pull-Down `R3` e `R4` (`100 kΩ`):** mantêm `/DATA_A` e `/DATA_B` referenciadas a `GND` nos períodos em que os microfones INMP441 entram em alta impedância (tri-state durante slots não ocupados ou durante o wake-up inicial), evitando leitura flutuante/ruído espúrio no controlador DMA I2S. Especial atenção ao slot direito de `DATA_B`: como apenas `M3` (`L/R=GND`) transmite nessa linha, o slot direito permanece em zero limpo graças a `R4`.
- **Filtro LC com Ferrite `FB1` (`MI0805K601R-10`):** apresenta impedância nominal de `600 Ω @ 100 MHz` (corrente nominal `1,5 A`, DCR máximo `0,10 Ω`). Isola ruídos digitais de alta frequência e bursts de chaveamento/Wi-Fi do ESP32-S3 (`+3V3`) antes de alimentar os microfones (`/MIC_3V3`).
- **Banco de Capacitores em `/MIC_3V3` (`C2=100 µF`, `C3=10 µF`, `C4=4,7 µF`, `C7=100 nF`, `C10=100 nF`, `C11=100 nF`):** fornece baixa impedância desde médias/baixas frequências (eletrolíticos `C2..C4`) até alta frequência (cerâmicos `100 nF`) para estabilizar o rail dos microfones.

---

## 4. Lista de Materiais (BOM Completa da PCB Atual)

A tabela abaixo lista todos os 27 *footprints* presentes na placa [Detector.kicad_pcb](../02_Diagramas_e_Projeto_KiCad/Projeto_KiCad/Detector.kicad_pcb) e suas conexões reais:

| Referência | Qtd | Valor / Part Number | Encapsulamento na PCB | Conexão na PCB Atual (`B.Cu`) | Função |
| :--- | :---: | :--- | :--- | :--- | :--- |
| `U1` | 1 | `ESP32-S3-DevKitC-1 N16R8` | Dual header 2×22 THT (passo 2,54 mm) | `+3V3`, `GND`, `GPIO4..7` | MCU Dual-Core, I2S Master/Slave, DSP e Wi-Fi |
| `M1`, `M2`, `M3` | 3 | `INMP441` (módulo redondo Ø 14,5 mm) | 6 pinos THT (passo 2,54 mm) | `/MIC_3V3`, `GND`, `/BCLK`, `/WS`, `/DATA_A` (`M1,M2`), `/DATA_B` (`M3`) | Captação acústica MEMS I2S 24 bits |
| `R1`, `R2` | 2 | `22 Ω` | Axial THT horizontal (`DIN0204`, passo 5,08 mm) | `R1`: `GPIO4↔/BCLK`; `R2`: `GPIO5↔/WS` | Amortecimento série de clocks I2S |
| `R3`, `R4` | 2 | `100 kΩ` | Axial THT horizontal (`DIN0204`, passo 5,08 mm) | `R3`: `/DATA_A↔GND`; `R4`: `/DATA_B↔GND` | Pull-down de estabilidade das linhas `SD` |
| `FB1` | 1 | `MI0805K601R-10` (`600 Ω @ 100 MHz`) | SMD `0805` (2012 métrico) na face `B.Cu` | `+3V3` ↔ `/MIC_3V3` | Isolamento RF/digital para rail dos microfones |
| `C1`, `C3` | 2 | `10 µF` (eletrolítico radial) | Radial THT (`D6.3mm_P2.50mm`) | `C1`: `+3V3↔GND`; `C3`: `/MIC_3V3↔GND` | Reservatório de carga / filtragem local |
| `C2` | 1 | `100 µF` (eletrolítico radial) | Radial THT (`D6.3mm_P2.50mm`) | `/MIC_3V3` ↔ `GND` | Bulk principal pós-`FB1` |
| `C4` | 1 | `4,7 µF` (eletrolítico radial) | Radial THT (`D6.3mm_P2.50mm`) | `/MIC_3V3` ↔ `GND` | Desacoplamento próximo ao setor de `M2` |
| `C7`, `C10`, `C11` | 3 | `100 nF` (cerâmico, cód. `104`) | Radial THT (`P2.50mm`) | `/MIC_3V3` ↔ `GND` | Desacoplamento de alta frequência |
| `C5` | 1 | `100 nF` *(reserva PCB)* | Radial THT (`P2.50mm`) | Pino 1 desconectado, Pino 2 em `GND` | Reserva mecânica na placa |
| `C6` | 1 | `1 µF` *(reserva PCB)* | Radial THT (`P2.50mm`) | Pino 1 desconectado, Pino 2 em `GND` | Reserva mecânica na placa |
| `C8`, `C9` | 2 | `10 µF`, `22 µF` *(reserva LoRa)* | Radial THT (`P2.50mm`) | Pino 1 desconectado, Pino 2 em `GND` | Reserva p/ alimentação LoRa |
| `FB2` | 1 | `MI0805K601R-10` *(reserva LoRa)* | SMD `0805` | Pinos 1 e 2 desconectados | Reserva p/ filtro LoRa |
| `U2` | 1 | `XL1276-P01` *(reserva LoRa)* | Footprint módulo SMD/castelado | Pin 1 → `AE1`; Pins 2, 9, 16 → `GND`; demais sem conexão | Reserva mecânica SX1276 915 MHz |
| `AE1` | 1 | `ANTENA ESPIRAL 915 MHz` | Pad THT Ø 3,20 mm | Conectado ao pino 1 (`ANT`) de `U2` | Pad RF da antena |
| `TP1`..`TP4` | 4 | Pads de teste `DIO2..DIO5` | Pad THT | Ligados aos pinos `DIO2..DIO5` de `U2` | Pontos de teste opcionais |

> [!TIP]
> **Observação sobre o esquemático vs. PCB:** No arquivo esquemático `Detector.kicad_sch`, os capacitores e resistores aparecem com footprint padrão `0805`, enquanto na placa `Detector.kicad_pcb` foram convertidos para **footprints THT radiais (`P2.50mm`) e axiais (`DIN0204`)** para viabilizar a montagem manual com furação unificada de `1,50 mm` (mantendo apenas `FB1` em `0805` soldado direto na face de cobre). Adicionalmente, os resistores `R5` e `R6` (`10 kΩ`) existem apenas no esquemático (antigos pull-ups de `NSS`/`NRESET` do LoRa) e não constam na PCB final face simples.

---

## 5. Características Mecânicas e de Fabricação (Laser + Percloreto)

Especificações aplicadas na revisão final da PCB (pasta [03_Fabricacao_Laser_e_Soldagem/](../03_Fabricacao_Laser_e_Soldagem/)):
- **Dimensões externas:** `150,0 × 200,0 mm` (centralização X simétrica, erro `< 0,03 mm`).
- **Camada única (`B.Cu`):** 0 vias, 0 jumpers.
- **Canaleta de ablação (clearance para o plano `GND`):** `1,00 mm`.
- **Largura das trilhas:** `0,80 mm` para sinais I2S (`/BCLK`, `/WS`, `/DATA_A`, `/DATA_B`, `GPIO4`, `GPIO5`); `1,00 mm` para `+3V3`, `/MIC_3V3` e RF (`AE1`).
- **Furação unificada (Solução 3 — Broca `1,50 mm`):** 100% dos furos THT em `1,50 mm` (`T1C1.500`), com pads ovais alargados (`2,70 × 2,00 mm` em `U1`, `M2`, `C1..C11`, `TP1..TP4`; `2,50 × 2,00 mm` em `M1`, `M3`; `2,00 × 2,00 mm` + `2,70 × 2,00 mm` em `R1..R4`; e Ø `3,20 mm` em `AE1`).
- **Equalização física das trilhas dos microfones:** comprimento acumulado de `399,104 mm` nos 3 ramos (`M1`, `M2`, `M3`). *(Nota: a legenda textual estática desenhada na camada `Dwgs.User` da PCB ainda exibe valores de uma iteração intermediária anterior; os comprimentos finais iguais estão gravados no cobre de `B.Cu`).*

