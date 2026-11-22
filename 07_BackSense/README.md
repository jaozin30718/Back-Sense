# BackSense v2.0 — Monitoramento Acústico 2D Multi-Nó + SRP-PHAT & DSP em Rust

Nova versão unificada do sistema **AuraSpartial / NoiseSense** equipada com todo o motor acústico, DSP e localização direcional em tempo real desenvolvido em Rust.

## Principais Recursos

### 1. Monitoramento Espacial & Conformidade Industrial (Galpão 2D)
- **Planta Acústica Interativa (`/`)**: mapa de calor espacial (interpolação IDW em dB SPL), obstáculos/máquinas, paredes, feixes direcionais (DoA mundo) de cada nó e **triangulação cruzada multi-nó** em tempo real.
- **Alertas NR-15 / ISO 45001**: banner global e classificação por nó (`NORMAL < 82 dB`, `WARNING >= 82 dB`, `CRITICAL >= 85 dB`).
- **Persistência SQLite Embutida (`backsense.db`)**: integração energética `Leq` automática (a cada 60 s ou sob demanda), registro de alertas (com *cooldown* de 60 s), relatórios Diário/Semanal/Mensal offline em Canvas e exportação **CSV**.
- **Configurador de Galpão (`/config_room.html`)**: editor visual para dimensões da planta, arraste/adição/rotação de nós (`180°` ou `360°`), obstáculos e paredes salvo em `room_config.json`.

### 2. Engenharia Acústica & Áudio por Nó Selecionado
- **Motor SRP-PHAT 360° & GCC-PHAT Linear**: ponderação espectral em banda útil, interpolação 16×, precedência de ataque (Haas), piso adaptativo (VAD SNR-SRP), refinamento sub-grau e **Mapa Polar + Calor dB (72 setores de 5°)** em Modo Instantâneo ou Acumulado.
- **Subtração Espectral de Ruído de Fundo (STFT)**: captura de perfil de ruído (1,5 s) e rastreamento adaptativo (*Minimum Statistics*) com sobreposição no espectro FFT.
- **Rack DSP Server-Side**: Beamformer Delay-and-Sum (Catmull-Rom) automático ou travável pelo radar, filtros Biquad (`HPF`, `LPF`, `Notch 60/120 Hz`), `Noise Gate`, `AGC`, `Master Gain` e `Soft Limiter`.
- **Escuta & Gravação**: Web Audio API (`/ws/audio`), saída direta Linux via `aplay`, gravação 4 canais (`M1`, `M2`, `M3`, `DSP`) em `.WAV` (`gravacoes/`) e perfis completos em JSON (`perfis/`).

### 3. Ingestão Dual-Protocolo + Simulador 2D
- **UDP Automático (porta padrão `5005`)**:
  - **`DET3` (14 bytes + PCM intercalado)**: compatível com o firmware ESP32-S3 atual.
  - **Legado AuraSpartial / NoiseSense (25 bytes `<BIQQHH` + PCM intercalado)**: identifica nós `'A'..'D'` e responde automaticamente ao sincronismo PTP na porta UDP `5007` (respondendo na `5006`).
- **USB Serial**: leitura direta de quadros `DET3` via termios Linux (`/dev/ttyACM*` / `/dev/ttyUSB*`).
- **Simulador Acústico 2D Multi-Nó (`--sim`)**: simula simultaneamente os nós configurados no galpão recebendo uma fonte sonora virtual clicável na planta (atraso geométrico real por velocidade do som $343\text{ m/s}$ + atenuação $1/r$).

---

## Compilação e Execução

```bash
cd 07_BackSense
cargo test
cargo build --release
```

### Modo Simulador 2D (teste completo sem hardware):
```bash
./target/release/backsense_server --sim
```

### Modo Produção (UDP Dual + Serial disponível pela Web):
```bash
./target/release/backsense_server --web-port 8080 --udp-port 5005 --ptp-port 5007
```

Acesse **`http://localhost:8080`** (Dashboard) e **`http://localhost:8080/config_room.html`** (Configurador do Galpão).

### Opções CLI
| Flag | Descrição | Padrão |
|---|---|---|
| `--web-port <porta>` | Porta HTTP/WebSocket da interface Web | `8080` |
| `--udp-port <porta>` | Porta UDP Dual (`DET3` + `AuraSpartial 25B`) | `5005` |
| `--ptp-port <porta>` | Porta PTP sync para nós legados | `5007` |
| `--node-id <id>` | Nó padrão atribuído a quadros `DET3`/Serial | `Nó A` |
| `--serial <dev>` | Inicia diretamente lendo porta USB Serial | — |
| `--data-dir <dir>` | Pasta para `backsense.db`, `room_config.json`, `perfis/` e `gravacoes/` | diretório atual |
| `--sim` | Inicia no Simulador Acústico 2D Multi-Nó | desligado |
| `--aplay` | Habilita saída direta Linux `aplay` ao iniciar | desligado |

