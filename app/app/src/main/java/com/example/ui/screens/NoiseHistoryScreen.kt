package com.example.ui.screens

import androidx.compose.foundation.background
import androidx.compose.foundation.border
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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.Send
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.model.LeituraRuido
import com.example.ui.components.NoiseWaveChart
import com.example.ui.theme.AmberWarn
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.EmeraldLive
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate700
import com.example.ui.theme.TechSlate800
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechWhite
import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale

/**
 * Tela de histórico acústico detalhado com amostragem contínua,
 * tabela de registros sonoros e módulo de injeção manual de decibéis para testes.
 */
@Composable
fun NoiseHistoryScreen(
    reading: LeituraRuido,
    onInjectTestDb: (Float) -> Unit,
    modifier: Modifier = Modifier
) {
    var entradaDecibeisTeste by remember { mutableStateOf("88.5") }
    val formatadorDataHora = remember { SimpleDateFormat("HH:mm:ss", Locale.getDefault()) }

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        contentPadding = PaddingValues(top = 12.dp, bottom = 24.dp)
    ) {
        // Gráfico de Onda Acústica Expandido
        item {
            NoiseWaveChart(points = reading.historicoPontos)
        }

        // Calibração e Injetor de Teste de Ruído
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
                        imageVector = Icons.Default.GraphicEq,
                        contentDescription = null,
                        tint = CyanNeon,
                        modifier = Modifier.size(18.dp)
                    )
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = "TESTE DE CALIBRAÇÃO DO CIRCUITO",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = CyanNeon
                    )
                }

                Spacer(modifier = Modifier.height(4.dp))
                Text(
                    text = "Injete valores de decibéis para validar alertas e interface antes de conectar o ESP-32 físico:",
                    fontSize = 11.sp,
                    color = TechSlate400
                )

                Spacer(modifier = Modifier.height(10.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    OutlinedTextField(
                        value = entradaDecibeisTeste,
                        onValueChange = { entradaDecibeisTeste = it },
                        label = { Text("Decibéis (dB)") },
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = CyanNeon,
                            unfocusedBorderColor = TechSlate700,
                            focusedTextColor = TechWhite,
                            unfocusedTextColor = TechWhite
                        ),
                        singleLine = true,
                        modifier = Modifier
                            .weight(1f)
                            .testTag("input_test_db")
                    )

                    Spacer(modifier = Modifier.width(10.dp))

                    Button(
                        onClick = {
                            val decibeis = entradaDecibeisTeste.toFloatOrNull()
                            if (decibeis != null) {
                                onInjectTestDb(decibeis)
                            }
                        },
                        colors = ButtonDefaults.buttonColors(
                            containerColor = CyanNeon,
                            contentColor = Color.Black
                        ),
                        shape = RoundedCornerShape(10.dp),
                        modifier = Modifier
                            .height(52.dp)
                            .testTag("btn_inject_db")
                    ) {
                        Icon(Icons.AutoMirrored.Filled.Send, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(modifier = Modifier.width(4.dp))
                        Text("Injetar", fontWeight = FontWeight.Bold)
                    }
                }
            }
        }

        // Tabela de Amostras Recentes Coletadas
        item {
            Column(
                modifier = Modifier
                    .fillMaxWidth()
                    .clip(RoundedCornerShape(18.dp))
                    .background(TechSlate850)
                    .border(1.dp, TechSlate700, RoundedCornerShape(18.dp))
                    .padding(16.dp)
            ) {
                Text(
                    text = "REGISTRO DE AMOSTRAS DE RUÍDO",
                    fontSize = 11.sp,
                    fontWeight = FontWeight.Bold,
                    letterSpacing = 1.sp,
                    color = TechSlate400
                )

                Spacer(modifier = Modifier.height(10.dp))

                val amostrasRecentes = reading.historicoPontos.takeLast(10).reversed()
                if (amostrasRecentes.isEmpty()) {
                    Text(
                        text = "Aguardando amostras do microfone...",
                        fontSize = 11.sp,
                        color = TechSlate400
                    )
                } else {
                    amostrasRecentes.forEachIndexed { indice, ponto ->
                        val ehCritico = ponto.decibeis >= 85f
                        val ehAviso = ponto.decibeis >= 75f
                        val corTexto = when {
                            ehCritico -> CoralAlarm
                            ehAviso -> AmberWarn
                            else -> TechWhite
                        }

                        Row(
                            modifier = Modifier
                                .fillMaxWidth()
                                .background(if (indice % 2 == 0) TechSlate800.copy(alpha = 0.5f) else Color.Transparent)
                                .padding(horizontal = 8.dp, vertical = 6.dp),
                            verticalAlignment = Alignment.CenterVertically,
                            horizontalArrangement = Arrangement.SpaceBetween
                        ) {
                            Row(verticalAlignment = Alignment.CenterVertically) {
                                Box(
                                    modifier = Modifier
                                        .size(6.dp)
                                        .clip(CircleShape)
                                        .background(if (ehCritico) CoralAlarm else if (ehAviso) AmberWarn else EmeraldLive)
                                )
                                Spacer(modifier = Modifier.width(8.dp))
                                Text(
                                    text = formatadorDataHora.format(Date(ponto.carimboTempo)),
                                    fontSize = 11.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = TechSlate400
                                )
                            }

                            Text(
                                text = String.format("%.1f dB(A)", ponto.decibeis),
                                fontSize = 12.sp,
                                fontWeight = FontWeight.Bold,
                                fontFamily = FontFamily.Monospace,
                                color = corTexto
                            )
                        }
                    }
                }
            }
        }
    }
}
