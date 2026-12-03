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
import androidx.compose.material.icons.filled.Hub
import androidx.compose.material.icons.filled.RestartAlt
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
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
import com.example.model.AlertaRuido
import com.example.model.CategoriaRuido
import com.example.model.LeituraRuido
import com.example.model.SeveridadeRuido
import com.example.model.StatusConexaoEsp32
import com.example.ui.components.NoiseWaveChart
import com.example.ui.components.SoundMeterGauge
import com.example.ui.theme.AmberWarn
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.EmeraldLive
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate700
import com.example.ui.theme.TechSlate800
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechWhite

/**
 * Tela principal do decibelímetro com medidor circular em tempo real,
 * telemetria espacial/NR-15 do BackSense 2.0, gráfico de onda e escala normativa.
 */
@Composable
fun SoundDashboardScreen(
    reading: LeituraRuido,
    alerts: List<AlertaRuido>,
    connectionStatus: StatusConexaoEsp32 = StatusConexaoEsp32.CONECTADO,
    serverAddress: String = "192.168.0.234:8080",
    isSimulated: Boolean = false,
    isDiscovering: Boolean = false,
    onSelectNode: (String) -> Unit = {},
    onRemoteCommand: (targetNode: String, action: String, value: Int) -> Unit = { _, _, _ -> },
    onReconnect: () -> Unit = {},
    onDiscoverServer: () -> Unit = {},
    onNavigateToSettings: () -> Unit = {},
    onResetStats: () -> Unit,
    onNavigateToAlerts: () -> Unit,
    modifier: Modifier = Modifier
) {
    val alertasAtivos = alerts.filter { !it.estaReconhecido }
    val bs = reading.backSense
    var confirmarRebootAlvo by remember { mutableStateOf<String?>(null) }

    if (confirmarRebootAlvo != null) {
        val alvoModal = confirmarRebootAlvo ?: "ALL"
        AlertDialog(
            onDismissRequest = { confirmarRebootAlvo = null },
            containerColor = TechSlate850,
            titleContentColor = TechWhite,
            textContentColor = TechSlate400,
            title = { Text("Reiniciar ESP32-S3?", fontWeight = FontWeight.Bold) },
            text = {
                Text(
                    if (alvoModal == "ALL") "Enviar comando de reinicialização remota para TODOS os nós ESP32-S3?"
                    else "Enviar comando de reinicialização remota para $alvoModal?"
                )
            },
            confirmButton = {
                TextButton(onClick = {
                    onRemoteCommand(alvoModal, "reboot", 0)
                    confirmarRebootAlvo = null
                }) {
                    Text("REINICIAR", color = CoralAlarm, fontWeight = FontWeight.Bold)
                }
            },
            dismissButton = {
                TextButton(onClick = { confirmarRebootAlvo = null }) {
                    Text("Cancelar", color = TechSlate400)
                }
            }
        )
    }

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        contentPadding = PaddingValues(top = 12.dp, bottom = 24.dp)
    ) {
        // Card de status quando desconectado ou procurando automaticamente o BackSense 2.0 (sem simulação ativa)
        if (!isSimulated && (connectionStatus == StatusConexaoEsp32.DESCONECTADO || isDiscovering)) {
            val corBordaCard = if (isDiscovering) CyanNeon else AmberWarn
            item {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(14.dp))
                        .background(corBordaCard.copy(alpha = 0.12f))
                        .border(1.dp, corBordaCard.copy(alpha = 0.45f), RoundedCornerShape(14.dp))
                        .padding(14.dp)
                ) {
                    Text(
                        text = if (isDiscovering) "Procurando BackSense 2.0 na rede..."
                        else "BackSense 2.0 não encontrado em $serverAddress",
                        fontSize = 12.sp,
                        fontWeight = FontWeight.Bold,
                        color = corBordaCard
                    )
                    Text(
                        text = if (isDiscovering) "Escutando beacon automático BSSR na rede Wi-Fi (UDP :5008)."
                        else "Verifique se o servidor Rust está rodando no PC e na mesma rede Wi-Fi.",
                        fontSize = 11.sp,
                        color = TechSlate400,
                        modifier = Modifier.padding(top = 2.dp)
                    )
                    Spacer(modifier = Modifier.height(10.dp))
                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        Button(
                            onClick = onDiscoverServer,
                            enabled = !isDiscovering,
                            colors = ButtonDefaults.buttonColors(containerColor = CyanNeon, contentColor = Color.Black),
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.weight(1f).height(38.dp)
                        ) {
                            if (isDiscovering) {
                                CircularProgressIndicator(
                                    modifier = Modifier.size(14.dp),
                                    strokeWidth = 2.dp,
                                    color = CyanNeon
                                )
                                Spacer(modifier = Modifier.width(6.dp))
                                Text("Buscando...", fontSize = 11.sp, fontWeight = FontWeight.Bold)
                            } else {
                                Icon(Icons.Default.Search, contentDescription = null, modifier = Modifier.size(15.dp))
                                Spacer(modifier = Modifier.width(4.dp))
                                Text("Procurar IP", fontSize = 11.sp, fontWeight = FontWeight.Bold)
                            }
                        }
                        OutlinedButton(
                            onClick = onNavigateToSettings,
                            shape = RoundedCornerShape(8.dp),
                            modifier = Modifier.weight(1f).height(38.dp)
                        ) {
                            Icon(Icons.Default.Settings, contentDescription = null, tint = TechWhite, modifier = Modifier.size(15.dp))
                            Spacer(modifier = Modifier.width(4.dp))
                            Text("Ajustar IP", fontSize = 11.sp, color = TechWhite)
                        }
                    }
                }
            }
        }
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

        // Card de Telemetria Espacial Multi-Nó e NR-15 (quando conectado ao BackSense 2.0)
        if (bs.conectadoAoServidor && !isSimulated) {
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
                        Icon(Icons.Default.Hub, contentDescription = null, tint = CyanNeon, modifier = Modifier.size(18.dp))
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(
                            text = "BACKSENSE 2.0 • MULTI-NÓ & NR-15",
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Bold,
                            letterSpacing = 1.sp,
                            color = CyanNeon
                        )
                        Spacer(modifier = Modifier.weight(1f))
                        Text(
                            text = "${bs.nosOnline}/${bs.totalNos} nós",
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Bold,
                            color = if (bs.nosOnline > 0) EmeraldLive else AmberWarn
                        )
                    }

                    Spacer(modifier = Modifier.height(10.dp))

                    val expTexto = bs.tempoMaxExposicaoMin?.let { min ->
                        if (min >= 60f) "${(min / 60f).toInt()}h ${(min % 60f).toInt()}m" else "${min.toInt()} min"
                    } ?: "Seguro (>8h)"

                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        horizontalArrangement = Arrangement.SpaceBetween
                    ) {
                        Column {
                            Text("DOSE NR-15 (8h)", fontSize = 9.sp, fontWeight = FontWeight.Bold, color = TechSlate400)
                            Text(
                                text = String.format("%.1f%%", bs.dose8hPct),
                                fontSize = 15.sp,
                                fontWeight = FontWeight.Black,
                                fontFamily = FontFamily.Monospace,
                                color = if (bs.dose8hPct >= 100f) CoralAlarm else if (bs.dose8hPct >= 50f) AmberWarn else EmeraldLive
                            )
                        }
                        Column(horizontalAlignment = Alignment.CenterHorizontally) {
                            Text("LIMITE EXPOSIÇÃO", fontSize = 9.sp, fontWeight = FontWeight.Bold, color = TechSlate400)
                            Text(
                                text = expTexto,
                                fontSize = 13.sp,
                                fontWeight = FontWeight.Bold,
                                fontFamily = FontFamily.Monospace,
                                color = TechWhite
                            )
                        }
                        Column(horizontalAlignment = Alignment.End) {
                            Text("REDE (${bs.protocoloAtivo})", fontSize = 9.sp, fontWeight = FontWeight.Bold, color = TechSlate400)
                            Text(
                                text = "FEC:${bs.fecRecuperados} NACK:${bs.nackRecuperados}",
                                fontSize = 11.sp,
                                fontWeight = FontWeight.Bold,
                                fontFamily = FontFamily.Monospace,
                                color = CyanNeon
                            )
                        }
                    }

                    val fonte = bs.fontesTrianguladas.firstOrNull()
                    if (fonte != null) {
                        Spacer(modifier = Modifier.height(8.dp))
                        Box(
                            modifier = Modifier
                                .fillMaxWidth()
                                .clip(RoundedCornerShape(8.dp))
                                .background(TechSlate800)
                                .padding(horizontal = 10.dp, vertical = 6.dp)
                        ) {
                            Text(
                                text = String.format(
                                    "Triangulação 2D (%s): X=%.2fm, Y=%.2fm (Conf. %d%%)",
                                    fonte.label, fonte.x, fonte.y, (fonte.confidence * 100f).toInt()
                                ),
                                fontSize = 11.sp,
                                fontFamily = FontFamily.Monospace,
                                color = EmeraldLive
                            )
                        }
                    }

                    if (bs.nos.isNotEmpty()) {
                        Spacer(modifier = Modifier.height(10.dp))
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            val chipGlobalSel = bs.noEmFoco.equals("GLOBAL", ignoreCase = true)
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(if (chipGlobalSel) CyanNeon.copy(alpha = 0.2f) else TechSlate800)
                                    .border(1.dp, if (chipGlobalSel) CyanNeon else TechSlate700, RoundedCornerShape(8.dp))
                                    .clickable { onSelectNode("GLOBAL") }
                                    .padding(horizontal = 8.dp, vertical = 6.dp)
                            ) {
                                Text("GLOBAL", fontSize = 10.sp, fontWeight = FontWeight.Bold, color = if (chipGlobalSel) CyanNeon else TechSlate400)
                            }
                            bs.nos.take(4).forEach { no ->
                                val sel = bs.noEmFoco.equals(no.nodeId, ignoreCase = true)
                                Box(
                                    modifier = Modifier
                                        .weight(1f)
                                        .clip(RoundedCornerShape(8.dp))
                                        .background(if (sel) CyanNeon.copy(alpha = 0.2f) else TechSlate800)
                                        .border(1.dp, if (sel) CyanNeon else TechSlate700, RoundedCornerShape(8.dp))
                                        .clickable { onSelectNode(no.nodeId) }
                                        .padding(horizontal = 6.dp, vertical = 6.dp),
                                    contentAlignment = Alignment.Center
                                ) {
                                    Text(
                                        text = when {
                                            !no.online -> "${no.nodeId}: off"
                                            no.paused -> "${no.nodeId}: PAUSA"
                                            else -> "${no.nodeId}: ${no.splDb.toInt()}dB"
                                        },
                                        fontSize = 10.sp,
                                        fontWeight = FontWeight.Bold,
                                        fontFamily = FontFamily.Monospace,
                                        color = when {
                                            !no.online -> TechSlate400
                                            no.paused -> AmberWarn
                                            sel -> CyanNeon
                                            else -> TechWhite
                                        },
                                        maxLines = 1
                                    )
                                }
                            }
                        }
                    }

                    // Controle Remoto ESP32 & Comunicação P2P
                    val alvoRemoto = if (bs.noEmFoco.equals("GLOBAL", ignoreCase = true)) "ALL" else bs.noEmFoco
                    val noRef = bs.nos.firstOrNull { it.nodeId.equals(bs.noEmFoco, ignoreCase = true) }
                        ?: bs.nos.firstOrNull { it.online }
                        ?: bs.nos.firstOrNull()
                    val estaPausado = noRef?.paused == true
                    val codecAtual = noRef?.codecMode ?: "DET5"
                    val ganhoAtual = noRef?.gainDb ?: 9
                    val paresP2p = noRef?.peersCount ?: 0
                    val rssiAtual = noRef?.rssiDbm ?: 0

                    Spacer(modifier = Modifier.height(10.dp))
                    Column(
                        modifier = Modifier
                            .fillMaxWidth()
                            .clip(RoundedCornerShape(12.dp))
                            .background(TechSlate800)
                            .border(1.dp, TechSlate700, RoundedCornerShape(12.dp))
                            .padding(10.dp),
                        verticalArrangement = Arrangement.spacedBy(8.dp)
                    ) {
                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.SpaceBetween,
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = "CONTROLE REMOTO • ALVO: $alvoRemoto",
                                fontSize = 10.sp,
                                fontWeight = FontWeight.Bold,
                                letterSpacing = 0.8.sp,
                                color = CyanNeon
                            )
                            val mqttBadge = if (bs.mqttBrokerAtivo) " • MQTT:${bs.mqttClientes}" else ""
                            Text(
                                text = "P2P:$paresP2p$mqttBadge | $codecAtual | ${if (ganhoAtual >= 0) "+$ganhoAtual" else "$ganhoAtual"}dB${if (rssiAtual != 0) " | ${rssiAtual}dBm" else ""}",
                                fontSize = 10.sp,
                                fontFamily = FontFamily.Monospace,
                                color = TechSlate400
                            )
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            RemoteActionChip(
                                label = if (estaPausado) "▶ Retomar" else "⏸ Pausar",
                                highlight = estaPausado,
                                accentColor = AmberWarn,
                                modifier = Modifier.weight(1f),
                                onClick = {
                                    if (alvoRemoto == "ALL") {
                                        onRemoteCommand("ALL", "p2p_sync_pause", if (estaPausado) 0 else 1)
                                    } else {
                                        onRemoteCommand(alvoRemoto, if (estaPausado) "resume" else "pause", 0)
                                    }
                                }
                            )
                            RemoteActionChip(
                                label = "💡 Piscar LED",
                                highlight = noRef?.ledBlinking == true,
                                accentColor = CyanNeon,
                                modifier = Modifier.weight(1f),
                                onClick = { onRemoteCommand(alvoRemoto, "blink", 30) }
                            )
                            RemoteActionChip(
                                label = "📡 Sync P2P",
                                highlight = false,
                                accentColor = EmeraldLive,
                                modifier = Modifier.weight(1f),
                                onClick = { onRemoteCommand("ALL", "p2p_sync_blink", 30) }
                            )
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            RemoteActionChip(
                                label = "Codec: $codecAtual",
                                highlight = false,
                                accentColor = CyanNeon,
                                modifier = Modifier.weight(1.2f),
                                onClick = {
                                    val nextCodec = if (codecAtual == "DET5") 0 else 1
                                    onRemoteCommand(alvoRemoto, "set_codec", nextCodec)
                                }
                            )
                            RemoteActionChip(
                                label = "Ganho -3dB",
                                highlight = false,
                                accentColor = TechWhite,
                                modifier = Modifier.weight(1f),
                                onClick = {
                                    onRemoteCommand(alvoRemoto, "set_gain", (ganhoAtual - 3).coerceIn(-6, 18))
                                }
                            )
                            RemoteActionChip(
                                label = "Ganho +3dB",
                                highlight = false,
                                accentColor = TechWhite,
                                modifier = Modifier.weight(1f),
                                onClick = {
                                    onRemoteCommand(alvoRemoto, "set_gain", (ganhoAtual + 3).coerceIn(-6, 18))
                                }
                            )
                        }

                        Row(
                            modifier = Modifier.fillMaxWidth(),
                            horizontalArrangement = Arrangement.spacedBy(6.dp)
                        ) {
                            RemoteActionChip(
                                label = "🆔 Reeleger IDs P2P",
                                highlight = false,
                                accentColor = TechSlate400,
                                modifier = Modifier.weight(1f),
                                onClick = { onRemoteCommand(alvoRemoto, "reelect", 0) }
                            )
                            RemoteActionChip(
                                label = "🔄 Reiniciar ESP",
                                highlight = true,
                                accentColor = CoralAlarm,
                                modifier = Modifier.weight(1f),
                                onClick = { confirmarRebootAlvo = alvoRemoto }
                            )
                        }
                    }
                }
            }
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

@Composable
private fun RemoteActionChip(
    label: String,
    highlight: Boolean,
    accentColor: Color,
    modifier: Modifier = Modifier,
    onClick: () -> Unit
) {
    Box(
        modifier = modifier
            .clip(RoundedCornerShape(8.dp))
            .background(if (highlight) accentColor.copy(alpha = 0.2f) else TechSlate850)
            .border(1.dp, if (highlight) accentColor else TechSlate700, RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 6.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            text = label,
            fontSize = 10.sp,
            fontWeight = FontWeight.Bold,
            color = if (highlight) accentColor else TechWhite,
            maxLines = 1
        )
    }
}
