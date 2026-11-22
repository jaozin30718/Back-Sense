package com.example.ui.components

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Path
import androidx.compose.ui.graphics.PathEffect
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.model.PontoHistoricoRuido
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate700
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechWhite

/**
 * Gráfico contínuo da pressão sonora em decibéis ao longo do tempo,
 * exibindo curvas de Bézier e linhas de referência para limiares de risco auditivo.
 */
@Composable
fun NoiseWaveChart(
    points: List<PontoHistoricoRuido>,
    warningThresholdDb: Float = 75f,
    criticalThresholdDb: Float = 85f,
    modifier: Modifier = Modifier
) {
    val limiteInferiorDb = 30f
    val limiteSuperiorDb = 110f
    val amplitudeEscala = limiteSuperiorDb - limiteInferiorDb

    val ultimoValorDecibeis = points.lastOrNull()?.decibeis ?: 40f
    val corOnda = when {
        ultimoValorDecibeis >= criticalThresholdDb -> CoralAlarm
        ultimoValorDecibeis >= warningThresholdDb -> Color(0xFFFFB300)
        else -> CyanNeon
    }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(18.dp))
            .background(TechSlate850)
            .border(1.dp, TechSlate700, RoundedCornerShape(18.dp))
            .padding(16.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .clip(CircleShape)
                    .background(corOnda)
            )
            Spacer(modifier = Modifier.width(6.dp))
            Text(
                text = "VARIAÇÃO DA PRESSÃO SONORA",
                fontSize = 11.sp,
                fontWeight = FontWeight.Bold,
                letterSpacing = 1.sp,
                color = TechSlate400
            )
            Spacer(modifier = Modifier.weight(1f))
            Text(
                text = String.format("%.1f dB(A)", ultimoValorDecibeis),
                fontSize = 13.sp,
                fontWeight = FontWeight.Bold,
                fontFamily = FontFamily.Monospace,
                color = corOnda
            )
        }

        Spacer(modifier = Modifier.height(10.dp))

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .height(150.dp)
        ) {
            Canvas(modifier = Modifier.fillMaxSize()) {
                val largura = size.width
                val altura = size.height

                // Linha de Referência Tracejada para Limiar Crítico de 85 dB (Norma NR-15)
                val normalizado85Db = ((criticalThresholdDb - limiteInferiorDb) / amplitudeEscala).coerceIn(0f, 1f)
                val posicaoY85Db = altura - (normalizado85Db * altura)

                drawLine(
                    color = CoralAlarm.copy(alpha = 0.6f),
                    start = Offset(0f, posicaoY85Db),
                    end = Offset(largura, posicaoY85Db),
                    strokeWidth = 1.5.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(8f, 6f), 0f)
                )

                // Linha de Referência Tracejada para Limiar de Aviso (75 dB)
                val normalizado75Db = ((warningThresholdDb - limiteInferiorDb) / amplitudeEscala).coerceIn(0f, 1f)
                val posicaoY75Db = altura - (normalizado75Db * altura)

                drawLine(
                    color = Color(0xFFFFB300).copy(alpha = 0.35f),
                    start = Offset(0f, posicaoY75Db),
                    end = Offset(largura, posicaoY75Db),
                    strokeWidth = 1.dp.toPx(),
                    pathEffect = PathEffect.dashPathEffect(floatArrayOf(4f, 6f), 0f)
                )

                if (points.size < 2) return@Canvas

                val passoX = largura / (points.size - 1)
                val caminhoLinha = Path()
                val caminhoPreenchimento = Path()

                points.forEachIndexed { indice, ponto ->
                    val coordenadaX = indice * passoX
                    val decibeisNormalizados = ((ponto.decibeis - limiteInferiorDb) / amplitudeEscala).coerceIn(0f, 1f)
                    val coordenadaY = altura - (decibeisNormalizados * altura)

                    if (indice == 0) {
                        caminhoLinha.moveTo(coordenadaX, coordenadaY)
                        caminhoPreenchimento.moveTo(coordenadaX, altura)
                        caminhoPreenchimento.lineTo(coordenadaX, coordenadaY)
                    } else {
                        val pontoAnterior = points[indice - 1]
                        val anteriorX = (indice - 1) * passoX
                        val anteriorNormalizadoY = ((pontoAnterior.decibeis - limiteInferiorDb) / amplitudeEscala).coerceIn(0f, 1f)
                        val anteriorY = altura - (anteriorNormalizadoY * altura)

                        // Interpolação Bézier para suavizar a onda de ruído
                        val controle1X = anteriorX + (coordenadaX - anteriorX) / 2f
                        val controle1Y = anteriorY
                        val controle2X = anteriorX + (coordenadaX - anteriorX) / 2f
                        val controle2Y = coordenadaY
                        caminhoLinha.cubicTo(controle1X, controle1Y, controle2X, controle2Y, coordenadaX, coordenadaY)
                        caminhoPreenchimento.cubicTo(controle1X, controle1Y, controle2X, controle2Y, coordenadaX, coordenadaY)
                    }
                }

                caminhoPreenchimento.lineTo(largura, altura)
                caminhoPreenchimento.close()

                // Desenho do gradiente translúcido abaixo da curva
                drawPath(
                    path = caminhoPreenchimento,
                    brush = Brush.verticalGradient(
                        colors = listOf(
                            corOnda.copy(alpha = 0.3f),
                            corOnda.copy(alpha = 0.0f)
                        ),
                        startY = 0f,
                        endY = altura
                    )
                )

                // Desenho do traço contínuo da onda sonora
                drawPath(
                    path = caminhoLinha,
                    color = corOnda,
                    style = Stroke(width = 3.dp.toPx(), cap = StrokeCap.Round)
                )

                // Ponto indicador circular da última amostra
                val ultimoPonto = points.last()
                val ultimoX = largura
                val ultimoNormalizadoY = ((ultimoPonto.decibeis - limiteInferiorDb) / amplitudeEscala).coerceIn(0f, 1f)
                val ultimoY = altura - (ultimoNormalizadoY * altura)

                drawCircle(color = corOnda.copy(alpha = 0.4f), radius = 8.dp.toPx(), center = Offset(ultimoX, ultimoY))
                drawCircle(color = Color.White, radius = 3.5.dp.toPx(), center = Offset(ultimoX, ultimoY))
            }
        }

        Spacer(modifier = Modifier.height(4.dp))

        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically
        ) {
            Text(
                text = "30 dB(A)",
                fontSize = 10.sp,
                color = TechSlate400
            )
            Spacer(modifier = Modifier.weight(1f))
            Text(
                text = "--- 85 dB (Limite Seguro)",
                fontSize = 10.sp,
                fontWeight = FontWeight.Bold,
                color = CoralAlarm
            )
            Spacer(modifier = Modifier.weight(1f))
            Text(
                text = "110 dB(A)",
                fontSize = 10.sp,
                color = TechSlate400
            )
        }
    }
}
