# Guia de Fabricação do Circuito por Gravação a Laser (Ablação de Tinta)

Este documento detalha o pacote de arquivos gerados na pasta [Fabricacao_Laser/Broca_1_5mm/](./) para a fabricação da placa [Detector.kicad_pcb](../02_Diagramas_e_Projeto_KiCad/Projeto_KiCad/Detector.kicad_pcb) utilizando máquina de corte/gravação a laser (diodo ou CO2) pelo método de **ablação de tinta preta seguida de corrosão química**, adaptada para **Broca de Furação de $1{,}50\text{ mm}$ (Solução 3)** com **Pads Ovais Alargados ($2{,}70 \times 2{,}00\text{ mm}$ e $2{,}50 \times 2{,}00\text{ mm}$)**, circuito rigorosamente centralizado, isolamento de **$1{,}00\text{ mm}$** para o GND e resoluções raster **exclusivas em 2400 DPI e 4800 DPI**.

---

## 1. Especificações Técnicas Implementadas na Placa

| Parâmetro | Valor Configurado | Justificativa / Comportamento no Laser |
| :--- | :---: | :--- |
| **Diâmetro dos Furos de Componentes** | **$1{,}50\text{ mm}$ (Unificado)** | Adaptação para furadeira manual/bancada com broca única de $1{,}50\text{ mm}$ (Solução 3). |
| **Geometria dos Pads (U1, M2, C1..C11, TP)** | **Ovais $2{,}70 \times 2{,}00\text{ mm}$** | No passo de $2{,}54\text{ mm}$, anel de cobre de $0{,}25\text{ mm}$ e folga livre de $0{,}54\text{ mm}$; eixo longitudinal de $2{,}70\text{ mm}$ com anel farto de $0{,}60\text{ mm}$. |
| **Geometria dos Pads (M1, M3)** | **Ovais $2{,}50 \times 2{,}00\text{ mm}$** | Anel anular de $0{,}50\text{ mm} \times 0{,}25\text{ mm}$, garantindo folga elétrica segura com a trilha `/WS`. |
| **Geometria dos Pads (R1..R4)** | **$2{,}00 \times 2{,}00\text{ mm}$ (P1) e $2{,}70 \times 2{,}00\text{ mm}$ (P2)** | O pino 1 preserva folga de $0{,}37\text{ mm}$ com a trilha `/DATA_A`, e o pino 2 tem anel estendido de $0{,}60\text{ mm}$. |
| **Ilha de Cobre (Pad) - Antena** | **$\varnothing 3{,}20\text{ mm}$** | `AE1`: anel anular de $0{,}85\text{ mm}$ para fixação mecânica extra-firme do conector SMA com furo de $1{,}50\text{ mm}$. |
| **Distância das Trilhas para o GND** | **$1{,}00\text{ mm}$** | Canaleta de ablação ampliada de $0{,}80$ para $1{,}00\text{ mm}$, garantindo isolamento seguro em lasers caseiros |
| **Largura das Trilhas de Dados/Clock** | **$0{,}80\text{ mm}$** | `/BCLK`, `/WS`, `/DATA_A`, `/DATA_B`, `Net-(U1-GPIO4)`, `Net-(U1-GPIO5)` |
| **Largura das Trilhas de Alimentação/RF** | **$1{,}00\text{ mm}$** | `+3V3`, `/MIC_3V3`, `Net-(AE1-A)` |
| **Centralização Física do Circuito** | **Simetria $X$ com erro $< 0{,}03\text{ mm}$** | Deslocamento de $-3{,}298\text{ mm}$ para a esquerda, equalizando as margens úteis em $6{,}78\text{ mm}$ de ambos os lados |
| **Camada de Cobre** | **Face Simples Exclusiva (`B.Cu`)** | Zero vias, zero jumpers, $100\%$ plana na face inferior |
| **Equalização Global Absoluta (M1, M2, M3)** | **$L = 399{,}104\text{ mm}$ ($\Delta L < 0{,}0002\text{ mm}$)** | Skew temporal menor que $0{,}001\text{ ps}$ (perfeita precisão acústica entre os 3 microfones) |

---

## 2. Visualização da Máscara a Laser (Solução 3: Broca 1,50 mm e Pads Adaptados)

Na imagem abaixo, as **linhas pretas representam exatamente onde o feixe laser dispara** (evaporando a tinta preta nas canaletas de isolamento de $1{,}00\text{ mm}$ e marcando os centros dos furos de $1{,}50\text{ mm}$). As **áreas brancas representam onde o laser desliga** (a tinta fica intacta, protegendo as trilhas, os pads ovais e o plano de terra contínuo):

![Máscara do Laser Centralizada com Pads Adaptados para 1,5mm](../02_Diagramas_e_Projeto_KiCad/Diagramas_Exportados/Detector_Laser_Preview.png)

---

## 3. Equalização Global Absoluta dos Microfones (M1, M2, M3)

Todas as 3 trilhas de dados dos microfones possuem rigorosamente o mesmo comprimento físico acumulado até os pinos receptores do ESP32:

| Microfone | Canal I2S | Linha de Dados | Comprimento Físico | Skew Absoluto vs M2 | Skew Temporal |
| :--- | :---: | :---: | :---: | :---: | :---: |
| **M1 (Norte)** | I2S0 (Left) | `/DATA_A` (ramo M1) | **$399{,}1044\text{ mm}$** | **$0{,}0000\text{ mm}$** | **$< 0{,}001\text{ ps}$** |
| **M2 (Oeste)** | I2S0 (Right) | `/DATA_A` (ramo M2) | **$399{,}1044\text{ mm}$** | **$0{,}0000\text{ mm}$** | **Referência** |
| **M3 (Leste)** | I2S1 (Master) | `/DATA_B` | **$399{,}1045\text{ mm}$** | **$0{,}0001\text{ mm}$** | **$< 0{,}001\text{ ps}$** |

### Geometria das Serpentinas e Segurança para Fabricação a Laser:
1. **Microfone M2 (`/DATA_A`):**
   - 14 pernas verticais ($7\text{ bumps}$) com altura $H = 23{,}67\text{ mm}$ e passo de $2{,}00\text{ mm}$ (folga livre entre cobres = **$1{,}20\text{ mm}$**).
2. **Microfone M1 (`/DATA_A`):**
   - 10 pernas horizontais estendidas para a esquerda no vão livre central ($X_{\text{esq}} = 52{,}22\text{ mm}$), adicionando $+195{,}94\text{ mm}$ com folga livre vertical entre voltas de **$1{,}70\text{ mm}$ a $2{,}20\text{ mm}$**.
3. **Microfone M3 (`/DATA_B`):**
   - 4 pernas verticais no corredor desobstruído da borda leste ($X \in [143{,}4, 149{,}4]\text{ mm}$), com altura $H = 77{,}20\text{ mm}$, adicionando $+324{,}03\text{ mm}$ com passo de $2{,}00\text{ mm}$ (folga livre entre cobres = **$1{,}20\text{ mm}$**).
4. **Preservação de Face Simples em B.Cu:** Zero jumpers, zero vias, zero cruzamentos planares.
5. **Backups de Segurança:**
   - Pré-broca 1,50 mm: [Detector_backup_before_drill_1_5mm.kicad_pcb](../../../Kicad/Detector/Detector_backup_before_drill_1_5mm.kicad_pcb).
   - Equalização individual: [Detector_backup_individual_matching.kicad_pcb](../../../Kicad/Detector/Detector_backup_individual_matching.kicad_pcb).

---

## 4. Estrutura de Arquivos Gerados (Pasta Separada `Broca_1_5mm/`)

Todos os arquivos atualizados para a broca de 1,50 mm estão organizados na pasta separada [Fabricacao_Laser/Broca_1_5mm/](./):

```
Fabricacao_Laser/Broca_1_5mm/
├── ORDEM_DE_EXECUCAO_LASER.txt                <-- Roteiro de passos de corte/gravação atualizado
├── README_INSTRUCOES_LASER.txt
├── SVG/
│   ├── Detector_Laser_NEGATIVO_ESPELHADO.svg   <-- [★ RECOMENDADO PARA LIGHTBURN / INKSCAPE]
│   ├── Detector_Laser_POSITIVO_ESPELHADO.svg
│   ├── Detector_Laser_NEGATIVO_NORMAL.svg
│   ├── Detector_Laser_POSITIVO_NORMAL.svg
│   └── Detector_Laser_CONTORNO_CORTE.svg       <-- [Contorno de corte 150x200 mm]
├── BMP/
│   ├── Detector_Laser_NEGATIVO_ESPELHADO_4800DPI.bmp <-- [★ ULTRA DEFINIÇÃO MÁXIMA: 5,29 µm/px, 128 MB]
│   ├── Detector_Laser_NEGATIVO_ESPELHADO_2400DPI.bmp <-- [★ ALTA DEFINIÇÃO BALANCEADA: 10,58 µm/px, 32 MB]
│   ├── Detector_Laser_POSITIVO_ESPELHADO_4800DPI.bmp
│   ├── Detector_Laser_POSITIVO_ESPELHADO_2400DPI.bmp
│   ├── Detector_Laser_NEGATIVO_NORMAL_4800DPI.bmp
│   ├── Detector_Laser_NEGATIVO_NORMAL_2400DPI.bmp
│   ├── Detector_Laser_POSITIVO_NORMAL_4800DPI.bmp
│   ├── Detector_Laser_POSITIVO_NORMAL_2400DPI.bmp
│   ├── Detector_Laser_CONTORNO_CORTE_4800DPI.bmp
│   └── Detector_Laser_CONTORNO_CORTE_2400DPI.bmp
├── PDF/
│   ├── Detector_Laser_NEGATIVO_ESPELHADO.pdf
│   ├── Detector_Laser_POSITIVO_ESPELHADO.pdf
│   └── Detector_Laser_NEGATIVO_NORMAL.pdf
├── DXF/
│   ├── Detector_Laser_B_Cu_Contornos_ESPELHADO.dxf <-- [★ Contornos vetoriais espelhados, origem (0,0)]
│   ├── Detector_Laser_B_Cu_Contornos_NORMAL.dxf    <-- [Contornos vetoriais vista Top, origem (0,0)]
│   └── Detector_Laser_CONTORNO_CORTE.dxf           <-- [Apenas o retângulo de corte 150x200 mm]
└── Gerber/
    ├── Detector-B_Cu.gbl                       <-- [Padrão industrial / FlatCAM]
    ├── Detector-Edge_Cuts.gm1
    ├── Detector.drl                            <-- [Furação Excellon unificada em 1.50 mm (T1C1.500)]
    └── Detector-drl_map.pdf
```

---

## 5. Como Operar nos Softwares mais Populares

### Opção 1: LaserGRBL (Raster Bitmap em 2400 ou 4800 DPI)
1. Abra [BMP/Detector_Laser_NEGATIVO_ESPELHADO_4800DPI.bmp](../../../Kicad/Detector/Fabricacao_Laser/Broca_1_5mm/BMP/Detector_Laser_NEGATIVO_ESPELHADO_4800DPI.bmp) ($5{,}29\ \mu\text{m/pixel}$, $28.375 \times 37.824\text{ px}$) para a máxima definição possível, ou [BMP/Detector_Laser_NEGATIVO_ESPELHADO_2400DPI.bmp](../../../Kicad/Detector/Fabricacao_Laser/Broca_1_5mm/BMP/Detector_Laser_NEGATIVO_ESPELHADO_2400DPI.bmp) ($10{,}58\ \mu\text{m/pixel}$, $14.188 \times 18.912\text{ px}$) para streaming rápido.
2. Modo de conversão: **1bit BW Dithering** ou **Linha a Linha (Tracing)**.
3. Dimensões exatas: Largura = `150.15 mm`, Altura = `200.15 mm`.
4. Defina o ponto inicial e inicie a gravação.

### Opção 2: LightBurn (Vetorial 1:1)
1. Importe o arquivo [SVG/Detector_Laser_NEGATIVO_ESPELHADO.svg](./SVG/Detector_Laser_NEGATIVO_ESPELHADO.svg).
2. Verifique se as dimensões importadas indicam exatamente **150,15 mm de largura por 200,15 mm de altura**.
3. Configure a camada para o modo **Preenchimento (Fill)**.
4. Defina a origem de trabalho e execute o enquadramento (*Frame*).
