# Guia Visual de Soldagem — Placa Gravada com DXF Não Espelhado (`NORMAL`)

Este guia e o arquivo [GUIA_VISUAL_SOLDAGEM.pdf](./GUIA_VISUAL_SOLDAGEM.pdf) foram calibrados **exclusivamente para a sua placa gravada com o DXF Não Espelhado (`Detector_Laser_B_Cu_Contornos_NORMAL.dxf`)**.

---

## 1. Regra de Ouro da Sua Placa (Lado dos Componentes vs. Lado da Solda)

Como você gravou o cobre usando o **DXF Não Espelhado**, a sua placa ficou configurada no **padrão tradicional de montagem Through-Hole (Furo Passante)**:

> [!IMPORTANT]
> - **LADO DA FIBRA (Lado liso, SEM cobre) = Lado de Inserir os Componentes (Topo):** É por este lado que você encaixa o **ESP32-S3 (`U1`)** (com as portas USB-C apontando para baixo e a blindagem metálica virada para cima), os resistores e os capacitores.
> - **FACE DO COBRE (Onde o laser gravou) = Lado da Solda (Fundo):** As pernas dos componentes atravessam os furos de $1{,}50\text{ mm}$ e saem na face do cobre, onde você aplica o ferro de solda e o estanho! *(A única exceção é o filtro SMD `FB1`, que é soldado diretamente nos dois pads retangulares da face do cobre).*

---

## 2. Mapa Geral e Zoom Pino a Pino (Olhando para a Face do Cobre)

Nas duas imagens abaixo, você está **olhando diretamente para a Face do Cobre da sua placa** (com a serpentina vertical de 14 pernas à **ESQUERDA** do ESP32 e os 4 resistores `R1..R4` à **DIREITA** do ESP32):

![Mapa Visual da Placa - Olhando para a Face do Cobre (DXF Não Espelhado)](./MAPA_SOLDAGEM_VISTA_NORMAL.png)

### Painel de Zoom nos 4 Blocos Principais (Olhando para a Face do Cobre)

![Zoom Pino a Pino - Olhando para a Face do Cobre (DXF Não Espelhado)](./ZOOM_DETALHES_SOLDAGEM_NORMAL.png)

---

## 3. Passo a Passo de Soldagem na Sua Placa

### Passo 1: Filtro `FB1` (SMD 0805 ou Jumper) — *Na Face do Cobre*
- **Onde fica:** Acima do ESP32, entre **`C2`** (à esquerda, $X=37{,}3$) e **`C1`** (à direita, $X=52{,}3$).
- **Como soldar:** Solde o *Ferrite Bead 0805* (ou um pequeno pedaço de terminal metálico / resistor de $0\ \Omega$) diretamente sobre os dois quadradinhos de cobre de `FB1`, unindo a trilha vermelha `+3V3` (direita) à trilha vermelha `/MIC_3V3` (esquerda).

### Passo 2: Resistores `R1`, `R2`, `R3` e `R4` (À direita do ESP32 na Face do Cobre)
Insira pelo lado da fibra (ou pelo lado do cobre, pois resistores não têm polaridade) de cima para baixo:
1. **`R1` ($22\ \Omega$ — Vermelho, Vermelho, Preto, Dourado):** Entre o 4º pino da coluna direita do ESP32 (`GPIO4`) e a trilha azul **`/BCLK`**.
2. **`R2` ($22\ \Omega$ — Vermelho, Vermelho, Preto, Dourado):** Logo abaixo de `R1`, entre o 5º pino (`GPIO5`) e a trilha roxa **`/WS`**.
3. **`R3` ($100\text{ k}\Omega$ — Marrom, Preto, Amarelo, Dourado):** Logo abaixo de `R2`, entre o 6º pino (`GPIO6` / `/DATA_A`) e o plano **`GND`**.
4. **`R4` ($100\text{ k}\Omega$ — Marrom, Preto, Amarelo, Dourado):** Logo abaixo de `R3`, entre o 7º pino (`GPIO7` / `/DATA_B`) e o plano **`GND`**.

### Passo 3: Capacitores Cerâmicos de $100\text{ nF}$ (Código `104` — Sem Polaridade)
- **`C7` ($100\text{ nF}$):** Abaixo/direita do microfone `M3` (borda direita da placa).
- **`C10` e `C11` ($100\text{ nF}$):** No canto inferior direito, ao lado da antena `AE1`.
- **`C5` ($100\text{ nF}$) e `C6` ($1\ \mu\text{F}$):** Posições de reserva à esquerda de `C2` (opcionais).

### Passo 4: Capacitores Eletrolíticos (`C1`, `C2`, `C3`, `C4`) — **ATENÇÃO À POLARIDADE (`+` e `−`)!**

> [!WARNING]
> **Nunca inverta os eletrolíticos:**
> - **Perna LONGA = Positivo (`+` / Pino 1):** Vai sempre soldada no pad da **trilha vermelha (`+3V3` ou `/MIC_3V3`)**.
> - **Perna CURTA (faixa branca `−` no corpo) = Negativo (`−` / Pino 2):** Vai sempre soldada no pad ligado ao **plano de terra cinza (`GND`)**.

Olhando para a **Face do Cobre** (como nos mapas acima):
- **`C1` ($10\ \mu\text{F}$):** Pino **`+` Positivo** no furo de **CIMA** (`+3V3`); Pino **`−` Negativo** no furo de **BAIXO** (`GND`).
- **`C2` ($100\ \mu\text{F}$):** Pino **`+` Positivo** no furo de **CIMA** (`/MIC_3V3`); Pino **`−` Negativo** no furo de **BAIXO** (`GND`).
- **`C3` ($10\ \mu\text{F}$, no topo ao lado de `M1`):** Pino **`+` Positivo** no furo de **CIMA** (`/MIC_3V3`); Pino **`−` Negativo** no furo de **BAIXO** (`GND`).
- **`C4` ($4{,}7\ \mu\text{F}$, abaixo de `M2` na esquerda):** Pino **`+` Positivo** no furo da **DIREITA** (`/MIC_3V3`, vermelho); Pino **`−` Negativo** no furo da **ESQUERDA** (`GND`, cinza).

---

### Passo 5: Como Encaixar o `ESP32-S3-DevKitC-1` (`U1`) Sem Erro

> [!CAUTION]
> **Confira antes de soldar o ESP32-S3:**
> 1. **Encaixando pelo LADO DA FIBRA (Recomendado):** Segure a placa com o **lado sem cobre (fibra)** virado para você. Encaixe o ESP32-S3 (ou as duas barras de soquete fêmea de 22 pinos) pelo lado da fibra, com as **portas USB-C apontando para BAIXO**. Assim, a fileira esquerda do ESP32 (`3V3`, `3V3`, `RST`, `GPIO4`, `GPIO5`, `GPIO6`, `GPIO7`) entra exatamente na fileira de furos que vai para os resistores `R1..R4`! Depois, vire a placa e solde os pinos na Face do Cobre.
> 2. **Verificação Infalível:** Antes de soldar, olhe escrito no próprio ESP32-S3 onde está o pino **`3V3`** (Pino 1) e certifique-se de que ele está entrando no furo **`Pino 1: +3V3`** (conectado à trilha vermelha `+3V3`, no topo da coluna que fica ao lado de `R1..R4`).

---

### Passo 6: Como Soldar os 3 Microfones `INMP441` (`M1`, `M2`, `M3`)

Cada plaquinha redonda **INMP441** tem os nomes dos 6 pinos escritos nela (`VDD`, `GND`, `SD`, `SCK`, `WS`, `L/R`). Olhando para a **Face do Cobre** (como no **Zoom 2, Zoom 3 e Zoom 4** acima), confira a posição exata de cada furo:

1. **`M1` (Microfone do Topo / Norte):**
   - **Coluna da Esquerda** (de cima para baixo): **`GND`** (cinza) $\rightarrow$ **`VDD`** (vermelho) $\rightarrow$ **`SD`** (verde).
   - **Coluna da Direita** (de cima para baixo): **`L/R`** (cinza) $\rightarrow$ **`WS`** (roxo) $\rightarrow$ **`SCK`** (azul).
2. **`M2` (Microfone da Esquerda / Oeste):**
   - **Fileira de Cima** (da esquerda para a direita): **`L/R`** (vermelho) $\rightarrow$ **`WS`** (roxo) $\rightarrow$ **`SCK`** (azul).
   - **Fileira de Baixo** (da esquerda para a direita): **`GND`** (cinza) $\rightarrow$ **`VDD`** (vermelho) $\rightarrow$ **`SD`** (verde).
3. **`M3` (Microfone da Direita / Leste):**
   - **Coluna da Esquerda** (de cima para baixo): **`SCK`** (azul) $\rightarrow$ **`WS`** (roxo) $\rightarrow$ **`L/R`** (cinza).
   - **Coluna da Direita** (de cima para baixo): **`SD`** (laranja) $\rightarrow$ **`VDD`** (vermelho) $\rightarrow$ **`GND`** (cinza).
   - *(Dica: Assim como no ESP32, se você encaixar os módulos `INMP441` pelo **Lado da Fibra / Sem Cobre** com a face do furo acústico virada para cima, todos os 6 pinos de `M1`, `M2` e `M3` já caem automaticamente na posição exata! Sempre confira o nome escrito no pino do módulo com a cor do furo no Zoom acima antes de soldar).*
