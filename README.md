# Detector Acústico Direcional 3× INMP441 + ESP32-S3 (PI 2026 2°)

Este diretório reúne os documentos principais, diagramas, projeto fonte no KiCad, pacote de fabricação a laser e soldagem, firmware ESP32-S3 e servidor/interface gráfica Python do projeto **Detector Acústico Triangular Direcional (TDOA)**.

---

## 1. Visão Geral

O sistema realiza a **captura sincronizada de áudio em 3 canais (`32 kHz`, 16 bits PCM)** utilizando três microfones MEMS digitais I2S (**INMP441**) dispostos em um **triângulo equilátero de 120 mm** sobre uma placa face simples (**150 × 200 mm**), controlada por um **ESP32-S3-DevKitC-1 (N16R8)**. Os blocos de áudio filtrados em tempo real no ESP32-S3 são transmitidos ao computador (via **Wi-Fi UDP** na porta `5005` ou **USB Serial** a `921600 baud` em modo binário `DET3`), onde o software em Python calcula a **direção de chegada do som (0° a ±180°)** por correlação cruzada **GCC-PHAT (TDOA)**, exibe radar/osciloscópio/VU meter ao vivo, reproduz áudio nas caixas de som e grava os 3 canais separados em `.wav`.

---

## 2. Estrutura de Pastas

| Pasta / Arquivo | Conteúdo |
| :--- | :--- |
| [README.md](./README.md) | Este guia geral e índice do pacote |
| [01_Documentacao_e_Descritivo/DESCRICAO_PROJETO.md](./01_Documentacao_e_Descritivo/DESCRICAO_PROJETO.md) | Descrição completa do projeto, arquitetura, protocolo `DET3`, DSP e algoritmos TDOA |
| [01_Documentacao_e_Descritivo/DESCRITIVO_CIRCUITO.md](./01_Documentacao_e_Descritivo/DESCRITIVO_CIRCUITO.md) | Descritivo técnico do circuito eletrônico, pinagem, topologia I2S, filtros e BOM |
| [01_Documentacao_e_Descritivo/PLANO_MELHORIA_AUDIO_ESP32S3.md](./01_Documentacao_e_Descritivo/PLANO_MELHORIA_AUDIO_ESP32S3.md) | Histórico técnico dos 5 níveis de otimização de áudio e sincronização implementados |
| [01_Documentacao_e_Descritivo/circuito_rev5.pdf](./01_Documentacao_e_Descritivo/circuito_rev5.pdf) | Diagrama esquemático de referência e notas da Revisão 5 (inclui arquitetura LoRa conceitual) |
| [01_Documentacao_e_Descritivo/circuito_rev5.tex](./01_Documentacao_e_Descritivo/circuito_rev5.tex) | Fonte LaTeX/CircuiTikZ do diagrama Revisão 5 |
| [02_Diagramas_e_Projeto_KiCad/Diagramas_Exportados/](./02_Diagramas_e_Projeto_KiCad/Diagramas_Exportados/) | PDFs e SVGs atualizados do esquemático (`Detector.kicad_sch`) e da PCB final (`Detector.kicad_pcb`), além de preview a laser |
| [02_Diagramas_e_Projeto_KiCad/Projeto_KiCad/](./02_Diagramas_e_Projeto_KiCad/Projeto_KiCad/) | Projeto fonte completo e autocontido para KiCad 10 (`.kicad_pro`, `.kicad_sch`, `.kicad_pcb`, símbolos, footprints `.pretty`, modelos 3D e relatórios ERC/DRC) |
| [03_Fabricacao_Laser_e_Soldagem/](./03_Fabricacao_Laser_e_Soldagem/) | Arquivos de ablação a laser para broca de 1,50 mm (`SVG/`, `DXF/`, `PDF/`, `Gerber/`) e guias visuais de soldagem |
| [04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino](./04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino) | Código-fonte completo do ESP32-S3 (FreeRTOS dual-core, I2S `driver/i2s_std.h`, DSP Biquad + Notches + UDP/USB, Eleição P2P de IDs e protocolo `DET4`) |
| [05_Servidor_PC_Python/](./05_Servidor_PC_Python/) | Interface gráfica Tkinter (`gui_detector.py`), servidor CLI (`servidor_teste_detector.py`) e `requirements.txt` |
| [06_Servidor_PC_Rust_Web/](./06_Servidor_PC_Rust_Web/) | Servidor web protótipo em Rust |
| [07_BackSense/](./07_BackSense/) | **BackSense v2.0**: Servidor de alta performance em Rust com interface Web em tempo real (WebSockets), TDOA 3D/2D por SRP-PHAT, Beamformer espacial de Zelinski, Triangulação 2D multi-nó com filtro $\alpha$-$\beta$, dosimetria de ruído ocupacional NR-15 e gravação automática de evidências |
| [app/](./app/) | **App Android (Monitor de Ruído)**: Aplicativo mobile em Kotlin/Jetpack Compose para monitoramento em tempo real do nível de ruído e decibéis (dBA), gráficos de onda, alertas e configurações do ESP32 |

---

## 3. Como Executar Rapidamente

### 3.1. Firmware ESP32-S3 (`04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino`)
1. Abra `teste_detector_esp32s3.ino` na Arduino IDE (com pacote **esp32 by Espressif** instalado).
2. Configure placa **`ESP32S3 Dev Module`** (verifique a porta UART ou USB CDC conforme a conexão utilizada).
3. Ajuste `WIFI_SSID`, `WIFI_PASS` e `SERVER_IP` nas linhas 39–41 para o IP do computador servidor na rede 2,4 GHz.
4. Compile e grave no módulo ESP32-S3-DevKitC-1 N16R8.

### 3.2. Servidor e Interface Gráfica no PC (`05_Servidor_PC_Python/`)
Requisitos no Linux: Python 3, `numpy`, `python3-tk` e `aplay` (`alsa-utils`, ou `paplay` no servidor CLI).

```bash
cd 05_Servidor_PC_Python

# Instalar dependência Python (se ainda não estiver no ambiente)
pip install -r requirements.txt

# Abrir interface gráfica completa (Radar 360°, VU meters, Osciloscópio, Player ao vivo e Gravação WAV)
python3 gui_detector.py

# Ou usar o servidor de terminal (CLI):
python3 servidor_teste_detector.py --udp --escutar 1
```

### 3.3. Aplicativo Mobile Android (`app/`)
Desenvolvido em **Kotlin** com **Jetpack Compose** e Gradle.
1. Abra a pasta `app/` no **Android Studio**.
2. Aguarde a sincronização do Gradle (`build.gradle.kts`).
3. Configure as variáveis de ambiente ou endpoints se necessário (veja `app/.env.example`).
4. Execute o app em um emulador Android ou dispositivo físico conectado via depuração USB.

> [!NOTE]
> Em `32 kHz` (Nível 5, taxa atual do firmware), o streaming contínuo dos 3 canais produz ~1,56 Mbps de payload útil; recomenda-se o modo **Wi-Fi UDP** (`--udp`, porta `5005`) na GUI ou CLI, pois a ponte UART padrão a `921600 baud` não comporta essa taxa de forma contínua.

> [!NOTE]
> Os arquivos raster bitmap pesados (`BMP/` de 2400 e 4800 DPI, ~801 MB) gerados para LaserGRBL foram omitidos desta pasta para manter o pacote leve e portátil; caso necessários, encontram-se no projeto original em `Fabricacao_Laser/Broca_1_5mm/BMP/` ou podem ser reexportados a partir dos vetoriais `SVG/` e `DXF/`.

