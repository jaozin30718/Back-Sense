package com.example.ui.screens

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.VolumeUp
import androidx.compose.material.icons.filled.ChevronRight
import androidx.compose.material.icons.filled.RestartAlt
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.model.AlertaRuido
import com.example.model.CategoriaRuido
import com.example.model.LeituraRuido
import com.example.model.SeveridadeRuido
import com.example.ui.components.NoiseWaveChart
import com.example.ui.components.SoundMeterGauge
import com.example.ui.theme.AmberWarn
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.EmeraldLive
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate700
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechWhite

/**
 * Tela principal do decibelímetro com medidor circular em tempo real,
 * gráfico de ondas acústicas e guia explicativo das faixas normativas de decibéis.
 */
@Composable
fun SoundDashboardScreen(
    reading: LeituraRuido,
    alerts: List<AlertaRuido>,
    onResetStats: () -> Unit,
    onNavigateToAlerts: () -> Unit,
    modifier: Modifier = Modifier
) {
    val alertasAtivos = alerts.filter { !it.estaReconhecido }

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        contentPadding = PaddingValues(top = 12.dp, bottom = 24.dp)
    ) {
        // Banner de Alerta Crítico (exibido caso o microfone registre valores acima do limite seguro)
        if (alertasAtivos.isNotEmpty()) {
            val alertaMaisSevero = alertasAtivos.firstOrNull { it.severidade == SeveridadeRuido.CRITICO } ?: alertasAtivos.first()
            val corFaixaAlerta = if (alertaMaisSevero.severidade == SeveridadeRuido.CRITICO) CoralAlarm else AmberWarn

            item {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(corFaixaAlerta.copy(alpha = 0.15f))
                        .border(1.dp, corFaixaAlerta.copy(alpha = 0.5f), RoundedCornerShape(14.dp))
                        .clickable { onNavigateToAlerts() }
                        .padding(14.dp)
                        .testTag("banner_noise_alert")
                ) {
                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        modifier = Modifier.fillMaxWidth()
                    ) {
                        Box(
                            modifier = Modifier
                                .size(36.dp)
                                .clip(CircleShape)
                                .background(corFaixaAlerta.copy(alpha = 0.2f)),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(
                                imageVector = Icons.Default.Warning,
                                contentDescription = null,
                                tint = corFaixaAlerta,
                                modifier = Modifier.size(20.dp)
                            )
                        }

                        Spacer(modifier = Modifier.width(12.dp))

                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "${alertasAtivos.size} Pico(s) de Ruído Detectado(s)",
                                fontWeight = FontWeight.Bold,
                                fontSize = 13.sp,
                                color = corFaixaAlerta
                            )
                            Text(
                                text = alertaMaisSevero.titulo + " • " + alertaMaisSevero.mensagem,
                                fontSize = 11.sp,
                                color = TechWhite,
                                maxLines = 1
                            )
                        }

                        Icon(
                            imageVector = Icons.Default.ChevronRight,
                            contentDescription = "Ver Alertas",
                            tint = corFaixaAlerta
                        )
                    }
                }
            }
        }

        // Medidor Principal tipo Decibelímetro
        item {
            SoundMeterGauge(reading = reading)
        }

        // Gráfico de Variação de Onda Acústica em Tempo Real
        item {
            NoiseWaveChart(points = reading.historicoPontos)
        }

        // Guia Normativo das Faixas Acústicas (Norma NR-15 e OMS)
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(18.dp))
                    .background(TechSlate850)
                    .border(1.dp, TechSlate700, RoundedCornerShape(18.dp))
                    .padding(16.dp)
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        imageVector = Icons.AutoMirrored.Filled.VolumeUp,
                        contentDescription = null,
                        tint = CyanNeon,
                        modifier = Modifier.size(18.dp)
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = "ESCALA DE NÍVEIS ACÚSTICOS",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = CyanNeon
                    )
                }

                Spacer(modifier = Modifier.height(10.dp))

                CategoriaRuido.entries.forEach { categoriaItem ->
                    val ehCategoriaAtual = reading.categoria == categoriaItem
                    val corCategoria = when (categoriaItem) {
                        CategoriaRuido.SILENCIOSO, CategoriaRuido.CONFORTAVEL -> EmeraldLive
                        CategoriaRuido.MODERADO -> CyanNeon
                        CategoriaRuido.ELEVADO -> AmberWarn
                        CategoriaRuido.PREJUDICIAL -> CoralAlarm
                    }

                    Row(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(8.dp))
                            .background(if (ehCategoriaAtual) corCategoria.copy(alpha = 0.12f) else androidx.compose.ui.graphics.Color.Transparent)
                            .padding(horizontal = 8.dp, vertical = 6.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        Box(
                            modifier = Modifier
                                .size(6.dp)
                                .clip(CircleShape)
                                .background(corCategoria)
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Column(modifier = Modifier.weight(1f)) {
                            Text(
                                text = "${categoriaItem.rotulo} (${categoriaItem.decibeisMinimos.toInt()}-${categoriaItem.decibeisMaximos.toInt()} dB)",
                                fontSize = 11.sp,
                                fontWeight = if (ehCategoriaAtual) FontWeight.Bold else FontWeight.Medium,
                                color = if (ehCategoriaAtual) TechWhite else TechSlate400
                            )
                            Text(
                                text = categoriaItem.descricao,
                                fontSize = 10.sp,
                                color = TechSlate400
                            )
                        }

                        if (ehCategoriaAtual) {
                            Text(
                                text = "ATUAL",
                                fontSize = 9.sp,
                                fontWeight = FontWeight.Black,
                                color = corCategoria
                            )
                        }
                    }
                }

                Spacer(modifier = Modifier.height(12.dp))

                Button(
                    onClick = onResetStats,
                    colors = ButtonDefaults.buttonColors(
                        containerColor = TechSlate700,
                        contentColor = TechWhite
                    ),
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(42.dp)
                        .testTag("btn_reset_stats")
                ) {
                    Icon(Icons.Default.RestartAlt, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Zerar Min / Max / Leq da Sessão", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                }
            }
        }
    }
}
