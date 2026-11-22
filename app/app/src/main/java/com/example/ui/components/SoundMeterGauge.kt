package com.example.ui.components

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Mic
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.model.CategoriaRuido
import com.example.model.LeituraRuido
import com.example.ui.theme.AmberWarn
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.EmeraldLive
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate700
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechWhite

/**
 * Componente visual do decibelímetro em arco com indicação de limiares de segurança
 * e métricas acústicas instantâneas.
 */
@Composable
fun SoundMeterGauge(
    reading: LeituraRuido,
    modifier: Modifier = Modifier
) {
    // Escala operacional padrão: de 30 dB(A) a 110 dB(A)
    val escalaMinima = 30f
    val escalaMaxima = 110f
    val proporcaoNormalizada = ((reading.decibeisAtuais - escalaMinima) / (escalaMaxima - escalaMinima)).coerceIn(0f, 1f)

    // Animação suave da agulha/arco
    val anguloVarreduraAnimado by animateFloatAsState(
        targetValue = proporcaoNormalizada * 240f,
        animationSpec = tween(durationMillis = 300),
        label = "animacaoVarreduraRuido"
    )

    // Determina a tonalidade visual de acordo com a severidade do som medido
    val corAlvo = when (reading.categoria) {
        CategoriaRuido.SILENCIOSO, CategoriaRuido.CONFORTAVEL -> EmeraldLive
        CategoriaRuido.MODERADO -> CyanNeon
        CategoriaRuido.ELEVADO -> AmberWarn
        CategoriaRuido.PREJUDICIAL -> CoralAlarm
    }

    val corAnimada by animateColorAsState(
        targetValue = corAlvo,
        animationSpec = tween(durationMillis = 250),
        label = "animacaoCorRuido"
    )

    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(20.dp))
            .background(TechSlate850)
            .border(1.dp, TechSlate700, RoundedCornerShape(20.dp))
            .padding(18.dp)
            .testTag("sound_meter_gauge"),
        horizontalAlignment = Alignment.CenterHorizontally
    ) {
        Row(
            verticalAlignment = Alignment.CenterVertically,
            modifier = Modifier.padding(bottom = 6.dp)
        ) {
            Icon(
                imageVector = Icons.Default.Mic,
                contentDescription = "Microfone do ESP-32",
                tint = corAnimada,
                modifier = Modifier.size(18.dp)
            )
            Spacer(modifier = Modifier.width(6.dp))
            Text(
                text = "DECIBELÍMETRO • MICROFONE ESP-32",
                fontSize = 11.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = 1.sp,
                color = TechSlate400
            )
        }

        // Mostrador Circular com Arco Graduado
        Box(
            modifier = Modifier.size(220.dp),
            contentAlignment = Alignment.Center
        ) {
            Canvas(modifier = Modifier.fillMaxSize().padding(14.dp)) {
                val espessuraTraco = 14.dp.toPx()
                val diametro = size.minDimension - espessuraTraco
                val cantoSuperiorEsquerdo = Offset(espessuraTraco / 2f, espessuraTraco / 2f)
                val tamanhoArco = Size(diametro, diametro)

                val anguloInicial = 150f
                val varreduraMaxima = 240f

                // Trilha de fundo escura do arco
                drawArc(
                    color = TechSlate700,
                    startAngle = anguloInicial,
                    sweepAngle = varreduraMaxima,
                    useCenter = false,
                    topLeft = cantoSuperiorEsquerdo,
                    size = tamanhoArco,
                    style = Stroke(width = espessuraTraco, cap = StrokeCap.Round)
                )

                // Marcação destacada na posição crítica de 85 dB (Norma NR-15)
                val proporcao85Db = ((85f - escalaMinima) / (escalaMaxima - escalaMinima)).coerceIn(0f, 1f)
                val radiano85Db = Math.toRadians((anguloInicial + proporcao85Db * varreduraMaxima).toDouble())
                val raioArco = diametro / 2f
                val centroX = cantoSuperiorEsquerdo.x + raioArco
                val centroY = cantoSuperiorEsquerdo.y + raioArco
                val inicioTracoX = centroX + (raioArco - 12.dp.toPx()) * Math.cos(radiano85Db).toFloat()
                val inicioTracoY = centroY + (raioArco - 12.dp.toPx()) * Math.sin(radiano85Db).toFloat()
                val fimTracoX = centroX + (raioArco + 12.dp.toPx()) * Math.cos(radiano85Db).toFloat()
                val fimTracoY = centroY + (raioArco + 12.dp.toPx()) * Math.sin(radiano85Db).toFloat()

                drawLine(
                    color = CoralAlarm,
                    start = Offset(inicioTracoX, inicioTracoY),
                    end = Offset(fimTracoX, fimTracoY),
                    strokeWidth = 3.dp.toPx(),
                    cap = StrokeCap.Round
                )

                // Arco ativo colorido com gradiente dinâmico
                if (anguloVarreduraAnimado > 0f) {
                    drawArc(
                        brush = Brush.sweepGradient(
                            0.0f to EmeraldLive,
                            0.4f to CyanNeon,
                            0.7f to AmberWarn,
                            1.0f to CoralAlarm
                        ),
                        startAngle = anguloInicial,
                        sweepAngle = anguloVarreduraAnimado,
                        useCenter = false,
                        topLeft = cantoSuperiorEsquerdo,
                        size = tamanhoArco,
                        style = Stroke(width = espessuraTraco, cap = StrokeCap.Round)
                    )
                }
            }

            // Exibição Numérica Central
            Column(horizontalAlignment = Alignment.CenterHorizontally) {
                Text(
                    text = String.format("%.1f", reading.decibeisAtuais),
                    fontSize = 44.sp,
                    fontWeight = FontWeight.Black,
                    fontFamily = FontFamily.Monospace,
                    color = TechWhite
                )
                Text(
                    text = "dB(A)",
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Bold,
                    color = corAnimada
                )
                Spacer(modifier = Modifier.height(4.dp))
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(6.dp))
                        .background(corAnimada.copy(alpha = 0.15f))
                        .padding(horizontal = 8.dp, vertical = 3.dp)
                ) {
                    Text(
                        text = reading.categoria.rotulo.uppercase(),
                        fontSize = 10.sp,
                        fontWeight = FontWeight.Bold,
                        color = corAnimada
                    )
                }
            }
        }

        Spacer(modifier = Modifier.height(10.dp))

        // Grade de Estatísticas Acústicas: Mínimo, Leq Médio, Pico Hold e Máximo
        Row(
            modifier = Modifier.fillMaxWidth(),
            horizontalArrangement = Arrangement.SpaceEvenly
        ) {
            QuadroEstatisticaAcustica(rotulo = "MÍNIMO", valor = String.format("%.1f dB", reading.decibeisMinimo), corTexto = EmeraldLive)
            QuadroEstatisticaAcustica(rotulo = "LEQ MÉDIO", valor = String.format("%.1f dB", reading.leqEquivalente), corTexto = CyanNeon)
            QuadroEstatisticaAcustica(rotulo = "PICO HOLD", valor = String.format("%.1f dB", reading.decibeisPico), corTexto = AmberWarn)
            QuadroEstatisticaAcustica(
                rotulo = "MÁXIMO",
                valor = String.format("%.1f dB", reading.decibeisMaximo),
                corTexto = if (reading.decibeisMaximo >= 85f) CoralAlarm else TechWhite
            )
        }
    }
}

/**
 * Caixa auxiliar para exibição de métricas numéricas acústicas.
 */
@Composable
private fun QuadroEstatisticaAcustica(
    rotulo: String,
    valor: String,
    corTexto: Color
) {
    Column(horizontalAlignment = Alignment.CenterHorizontally) {
        Text(
            text = rotulo,
            fontSize = 9.sp,
            fontWeight = FontWeight.Bold,
            color = TechSlate400
        )
        Spacer(modifier = Modifier.height(2.dp))
        Text(
            text = valor,
            fontSize = 12.sp,
            fontWeight = FontWeight.Bold,
            fontFamily = FontFamily.Monospace,
            color = corTexto
        )
    }
}
