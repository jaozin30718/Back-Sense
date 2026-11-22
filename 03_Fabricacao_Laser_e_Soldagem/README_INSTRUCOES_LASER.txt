GUIA DE FABRICAÇÃO DO CIRCUITO DETECTOR POR ABLAÇÃO A LASER (SOLUÇÃO BROCA 1,50 MM)
========================================================================================

1. MÉTODO DE FABRICAÇÃO (TINTA PRETA + ÁCIDO PERCLORETO):
---------------------------------------------------------
- Passo 1: Limpe e lixe levemente uma placa virgem de 150 x 200 mm (face simples B.Cu).
- Passo 2: Aplique uma camada fina e homogênea de tinta spray preto fosco. Deixe secar completamente.
- Passo 3: Coloque a placa na máquina a laser com a face de cobre/tinta voltada PARA CIMA.
- Passo 4: O feixe laser queima (evapora) a tinta preta EXCLUSIVAMENTE nas canaletas de isolamento de 1,00 mm e centros dos furos de 1,50 mm.
- Passo 5: Mergulhe a placa na solução de percloreto de ferro. O ácido corrói o cobre exposto pelo laser.
- Passo 6: Lave com água e remova a tinta preta restante com solvente (tíner/álcool isopropílico).
- Passo 7: Fure todos os centros com a broca de 1,50 mm. O laser já terá gravado o guia central de cada furo!
- Resultado: Placa 100% plana em face simples, trilhas com isolamento de 1,00 mm e pads ovais reforçados!

2. QUAL ARQUIVO ESCOLHER?
-------------------------
A) Se você usa LightBurn, LaserGRBL, Inkscape ou softwares vetoriais:
   >>> ESCOLHA: SVG/Detector_Laser_NEGATIVO_ESPELHADO.svg <<<
   - Preto: É onde o laser dispara (canaletas de 1,00 mm onde o cobre será removido).
   - Branco: É onde o laser desliga (tinta preservada sobre as trilhas e plano GND).
   - Espelhado: Já está invertido horizontalmente para que, ao gravar na face de cobre virada para cima, os pinos coincidam na montagem!

B) Se o seu software faz gravação raster (LaserGRBL / BMP):
   >>> ESCOLHA: BMP/Detector_Laser_NEGATIVO_ESPELHADO_4800DPI.bmp (ou 2400DPI) <<<
   - Resolução 4800 DPI: 5,29 µm/pixel (máxima precisão).
   - Resolução 2400 DPI: 10,58 µm/pixel (ótimo balanço velocidade/tamanho).

C) Se você usa FlatCAM ou gerador de G-Code a partir de Gerber:
   >>> USE OS ARQUIVOS NA PASTA: Gerber/ <<<
   - Detector-B_Cu.gbl (cobre inferior)
   - Detector-Edge_Cuts.gm1 (contorno da placa 150x200 mm)
   - Detector.drl (furação Excellon padronizada para broca de 1,50 mm - T1C1.500)

3. PARÂMETROS TÍPICOS DE LASER (DIODO 5W / 10W / 20W):
------------------------------------------------------
- Foco: Ajustar rigorosamente na superfície da tinta com gabarito de foco.
- Velocidade: 800 a 1500 mm/min (ajuste conforme a potência).
- Potência: 30% a 60% (o objetivo é queimar a tinta sem carbonizar a fibra ou danificar o cobre).
- Dica: Uma passagem lenta ou duas rápidas com Air Assist produzem canaletas perfeitas.
