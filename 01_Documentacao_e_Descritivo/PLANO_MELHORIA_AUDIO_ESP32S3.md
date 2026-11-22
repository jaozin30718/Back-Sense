# Plano de Melhoria de Áudio no ESP32-S3 (Por Níveis)

Este plano divide as melhorias do áudio no firmware [teste_detector_esp32s3.ino](../04_Firmware_ESP32S3/teste_detector_esp32s3/teste_detector_esp32s3.ino) em **5 níveis progressivos**. Cada nível só é iniciado após a validação prática em bancada e o seu feedback sobre o resultado do nível anterior.

> [!IMPORTANT]
> **Princípio de Preservação do Radar (TDOA):** Todos os filtros de áudio aplicados em `M1` (Topo), `M2` (Direita) e `M3` (Esquerda) no ESP32-S3 devem usar **algoritmos e coeficientes idênticos** (ou ganho linkado entre os 3 canais) para não alterar a diferença de fase relativa usada pelo cálculo GCC-PHAT no PC.

## Visão Geral dos Níveis

```mermaid
flowchart LR
    N1["Nível 1: 24-bit + DC Blocker"] --> F1{"Feedback N1"}
    F1 --> N2["Nível 2: Dual-Core FreeRTOS + Wi-Fi RF"]
    N2 --> F2{"Feedback N2"}
    F2 --> N3["Nível 3: Ganho + Soft Limiter / AGC"]
    N3 --> F3{"Feedback N3"}
    F3 --> N4["Nível 4: Filtro Passa-Faixa Biquad"]
    N4 --> F4{"Feedback N4"}
    F4 --> N5["Nível 5: Taxa 32/48 kHz + Sync PC"]
```

| Nível | Foco Principal | Arquivos Afetados | Impacto na Rede / USB | Risco para TDOA |
| :--- | :--- | :--- | :--- | :--- |
| **Nível 1** | Remoção de offset DC em 24 bits reais | Firmware ESP32-S3 | Nenhum (16 kHz mantido) | **Positivo** (limpa energia DC) |
| **Nível 2** | Captura I2S sem travar + menos ruído Wi-Fi | Firmware ESP32-S3 | Nenhum (16 kHz mantido) | **Positivo** (evita perda de sync) |
| **Nível 3** | Ganho audível + proteção contra clipping | Firmware ESP32-S3 | Nenhum | **Neutro** (com ganho linkado) |
| **Nível 4** | Corte de 60 Hz / vento e chiado agudo | Firmware ESP32-S3 | Nenhum | **Positivo** (melhora SNR do GCC-PHAT) |
| **Nível 5** | Alta definição (`32 kHz` ou `48 kHz`) | Firmware + GUI/Servidor PC | Sobe taxa UDP; limita USB UART binária | **Muito Positivo** (2x–3x mais resolução) |

---

## Nível 1 — Processamento em 24 bits Reais + Filtro DC Blocker (~20 Hz)

### Diagnóstico Atual
Hoje `sat_i32_to_s16` descarta logo na entrada os 15 bits menos significativos (`val >> 15`) e não remove o offset DC natural dos microfones INMP441. Além disso, os primeiros instantes pós-boot não descartam o tempo de estabilização (*wake-up time*, ~80 ms) do INMP441.

### Alterações Planejadas
1. **Leitura completa de 24 bits:** Extrair os 24 bits válidos (`val >> 8`) em `float` na FPU em hardware do ESP32-S3 antes de reduzir para 16 bits.
2. **DC Blocker IIR idêntico nos 3 canais:** Aplicar `y[n] = x[n] - x[n-1] + R * y[n-1]` (com corte aproximado em `20 Hz` a `16 kHz`) para centralizar as ondas exatamente em zero.
3. **Descarte de transiente inicial:** Ignorar os primeiros `~100 ms` de leitura I2S logo após `configurar_i2s_3_microfones()` para evitar o estalo de inicialização dos microfones.
4. **Ganho mantido igual nesta etapa (`+6 dB`):** Preservar a mesma escala atual de saída para isolar e validar apenas o efeito da limpeza do nível DC.

### Critérios de Sucesso e Feedback Esperado
* **Como validar:** Compilar, gravar no ESP32-S3 e observar a GUI ([gui_detector.py](../05_Servidor_PC_Python/gui_detector.py)) em ambiente silencioso.
* **O que observar:**
  1. As formas de onda no osciloscópio ficam **centradas na linha zero** (sem deslocamento vertical constante).
  2. O RMS em silêncio cai para o piso de ruído real da sala.
* **Decisão antes do Nível 2:** Confirmar se o offset DC zerou, qual o valor típico de RMS em silêncio de `M1`, `M2` e `M3` e se sumiram eventuais estalos iniciais.

---

## Nível 2 — Captura Dual-Core (FreeRTOS) + Redução de Ruído Eletromagnético do Wi-Fi

### Diagnóstico Atual
Um único `loop()` faz leitura I2S (`I2S_NUM_0` e `I2S_NUM_1`), conversão, envio `WiFiUDP`, eventual `WiFi.reconnect()` e saída serial. Como `dma_buf_count = 6` e `dma_buf_len = 128` seguram apenas `48 ms` a `16 kHz`, atrasos na pilha Wi-Fi podem causar *overrun* no DMA ou falhas em `I2S_NUM_1` (que preenche zeros no `memset` após timeout de `10 ms`). Além disso, o TX Wi-Fi na potência máxima padrão gera picos de corrente nos 3,3 V que costumam vazar como chiado/pulsação para os microfones.

### Alterações Planejadas
1. **Separação em 2 Tasks FreeRTOS:**
   * **Task Áudio (Core 1, prioridade alta):** Exclusiva para leitura síncrona `I2S_NUM_0` + `I2S_NUM_1` e DSP leve, enviando blocos prontos para uma fila (`xQueueCreate`, ~20 blocos = ~160 ms de folga).
   * **Task Rede/Serial (Core 0):** Consome a fila e envia UDP/Serial sem nunca atrasar ou bloquear a leitura do I2S.
2. **Sincronização robusta de I2S0 e I2S1:** Remover preenchimento artificial com zeros por timeout curto no canal `I2S_NUM_1` e verificar estabilidade de relógio (opcionalmente migrando da API legada `driver/i2s.h` para `driver/i2s_std.h` mantendo a GPIO Matrix validada no S3).
3. **Ajuste de potência Wi-Fi TX:** Configurar `WiFi.setTxPower(WIFI_POWER_15dBm)` (ou `WIFI_POWER_11dBm` se o roteador estiver próximo) para reduzir ruído de burst de RF no barramento de 3,3 V.

### Trade-offs
* Aumenta levemente a estrutura do firmware (uso explícito de FreeRTOS `xTaskCreatePinnedToCore` e `QueueHandle_t`).
* Reduzir potência TX melhora o ruído elétrico nos microfones, mas reduz um pouco o alcance máximo se a placa ficar longe do roteador.

### Critérios de Sucesso e Feedback Esperado
* **Como validar:** Rodar streaming Wi-Fi na GUI por 1–2 minutos ouvindo ao vivo em silêncio e falando, observando a taxa de pacotes (`~125 pac/s`).
* **Decisão antes do Nível 3:** Confirmar ausência de cliques/cortes, avaliar redução de chiado/pulsação do Wi-Fi e confirmar se o sinal Wi-Fi permaneceu estável.

---

## Nível 3 — Dinâmica e Volume: Ganho em 24 bits + Soft Limiter (ou AGC Linkado)

### Diagnóstico Atual
Com `val >> 15` (`+6 dB`) e saturação dura (`±32767`), vozes normais a 1–2 m ficam baixas, enquanto palmas próximas sofrem *hard clipping* ríspido.

### Alterações Planejadas (2 abordagens para escolher no seu feedback do Nível 2)
* **Opção A (Mais simples — Ganho Fixo + Soft Limiter):** Amplificação na etapa `float` em torno de `+12 dB` a `+15 dB` (`4x` a `5,6x`), seguida de limitador/saturação suave (`tanh` ou compressor rápido de pico) perto do fundo de escala. Preserva relação dinâmica natural para o TDOA.
* **Opção B (AGC Multicanal Linkado):** Controle automático de ganho que mede o maior pico entre M1, M2 e M3 e aplica o **exato mesmo ganho** nos 3 canais simultaneamente (mantendo a calibração relativa entre microfones), com teto máximo de ganho para não puxar chiado no silêncio.

### Trade-offs
* **Opção A:** Som mais natural e mais simples; fontes muito distantes ainda ficam mais baixas que fontes próximas.
* **Opção B:** Nivela automaticamente fala próxima e distante, mas com leve risco de "respiração" no ruído de fundo entre falas.

### Critérios de Sucesso e Feedback Esperado
* **Como validar:** Escuta ao vivo na GUI falando a `~0,5 m` e `~2,0 m` e batendo palma próxima; gravar `.WAV` de teste.
* **Decisão antes do Nível 4:** Informar se o volume de fala ficou adequado, se palmas deixaram de rachar e se o radar TDOA manteve a precisão angular.

---

## Nível 4 — Limpeza Espectral: Filtro Passa-Faixa Biquad (e Noise Gate Opcional)

### Diagnóstico Atual
Mesmo após DC Blocker, sons graves de ambiente (< 80 Hz), zumbido elétrico de `60 Hz` da fonte/rede e chiado agudo próximo à frequência de Nyquist (`8 kHz` a `16 kHz`) atravessam livremente.

### Alterações Planejadas
1. **Passa-Alta Biquad (2ª ordem, `~85 Hz`):** Substitui ou complementa o DC Blocker para eliminar zumbido de `60 Hz`, vento, ar-condicionado e batidas mecânicas na mesa.
2. **Passa-Baixa Biquad (2ª ordem, `~7 kHz` em `16 kHz`):** Suaviza chiado agudo térmico de alta frequência sem abafar a inteligibilidade da voz.
3. **Execução idêntica nos 3 canais:** Mesmos coeficientes `b0, b1, b2, a1, a2` aplicados em M1, M2 e M3 para não criar defasagem artificial.
4. *(Opcional)* **Noise Gate Linkado Suave:** Atenua ruído residual quando todos os 3 microfones estão abaixo do limiar de fala/evento.

### Trade-offs
* Atenua subgraves abaixo de `85 Hz` (excelente para voz, palmas e ambiente; não indicado se o objetivo futuro envolver sons subgraves < 80 Hz).

### Critérios de Sucesso e Feedback Esperado
* **Como validar:** Comparar gravação `.WAV` e escuta ao vivo antes vs. depois do filtro; testar detecção de direção no radar para garantir que o limiar da GUI (`max_rms > 100`) continua disparando normalmente.
* **Decisão antes do Nível 5:** Avaliar clareza/timbre da voz e decidir se vale seguir para taxa de amostragem mais alta ou parar em `16 kHz`.

---

## Nível 5 — Alta Definição (`32 kHz` ou `48 kHz`) + Sincronização Dinâmica no PC

### Diagnóstico Atual
Em `16000 Hz`, a banda máxima de áudio é `8 kHz` e cada amostra equivale a `62,5 µs` (~2,1 cm no ar — apenas ~5,6 amostras de atraso máximo entre os microfones da placa). Além disso, no lado do PC, `AudioOutputThread` em [gui_detector.py](../05_Servidor_PC_Python/gui_detector.py#L161-L215) e `iniciar_player_audio` em [servidor_teste_detector.py](../05_Servidor_PC_Python/servidor_teste_detector.py#L271) abrem o `aplay` fixo em `16000 Hz` e não reiniciam o player se `sr` mudar no pacote.

### Alterações Planejadas
1. **No ESP32-S3:** Subir `SAMPLE_RATE` para **`32000`** (equilibrado) ou **`48000`** (máxima fidelidade), recalcular os coeficientes dos filtros Biquad para a nova taxa e manter pacote UDP abaixo de `1460 bytes` (com `BLOCK_SAMPLES = 128`, pacote = `782 bytes`; ou `BLOCK_SAMPLES = 192`, pacote = `1166 bytes`).
2. **No PC ([gui_detector.py](../05_Servidor_PC_Python/gui_detector.py) e [servidor_teste_detector.py](../05_Servidor_PC_Python/servidor_teste_detector.py)):**
   * Fazer `AudioOutputThread` e o player CLI detectarem dinamicamente mudanças de `sample_rate` (`sr`) nos pacotes recebidos e reabrirem o `aplay` na taxa correta.
   * Ajustar o tamanho da janela do histórico de TDOA proporcionalmente a `sr` (~16–20 ms) para manter a precisão e suavidade do radar.

### Trade-offs
* Dobra (`32 kHz`, ~1,56 Mbps) ou triplica (`48 kHz`, ~2,34 Mbps) a banda de rede no Wi-Fi UDP.
* **Incompatível com modo binário pela UART a `921600 baud`:** nessa velocidade de áudio, a captura contínua dos 3 canais deve ser usada via **Wi-Fi UDP** (ou USB OTG CDC nativa, se conectada nessa porta).

### Critérios de Sucesso
* Áudio ao vivo reproduzido no PC na velocidade/pitch corretos (sem acelerar 2x/3x), gravação `.WAV` com duração fiel ao tempo real e maior estabilidade angular no radar 360°.
