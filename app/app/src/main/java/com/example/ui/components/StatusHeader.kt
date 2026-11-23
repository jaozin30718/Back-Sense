package com.example.ui.components

import androidx.compose.animation.AnimatedVisibility
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.CloudDone
import androidx.compose.material.icons.filled.CloudOff
import androidx.compose.material.icons.filled.Pause
import androidx.compose.material.icons.filled.PlayArrow
import androidx.compose.material.icons.filled.Sync
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.model.StatusConexaoEsp32
import com.example.ui.theme.AmberWarn
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.EmeraldLive
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate700
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechWhite

/**
 * Barra superior de status que exibe o estado de conexão do ESP-32,
 * controle de pausa/reprodução da escuta e alternância do modo offline.
 */
@Composable
fun StatusHeader(
    connectionStatus: StatusConexaoEsp32,
    deviceName: String,
    isMonitoring: Boolean,
    onToggleMonitoring: () -> Unit,
    onToggleOffline: () -> Unit,
    modifier: Modifier = Modifier
) {
    val corStatus = when (connectionStatus) {
        StatusConexaoEsp32.CONECTADO -> EmeraldLive
        StatusConexaoEsp32.CONECTANDO -> CyanNeon
        StatusConexaoEsp32.MODO_OFFLINE -> AmberWarn
        StatusConexaoEsp32.DESCONECTADO -> CoralAlarm
    }

    val rotuloStatus = when (connectionStatus) {
        StatusConexaoEsp32.CONECTADO -> "BACKSENSE ONLINE"
        StatusConexaoEsp32.CONECTANDO -> "CONECTANDO..."
        StatusConexaoEsp32.MODO_OFFLINE -> "MODO OFFLINE"
        StatusConexaoEsp32.DESCONECTADO -> "DESCONECTADO"
    }

    Column(
        modifier = modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(bottomStart = 20.dp, bottomEnd = 20.dp))
            .background(TechSlate850)
            .padding(horizontal = 16.dp, vertical = 12.dp)
    ) {
        Row(
            modifier = Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.SpaceBetween
        ) {
            Column {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Text(
                        text = "BACKSENSE 2.0",
                        fontSize = 17.sp,
                        fontWeight = FontWeight.Black,
                        color = CyanNeon,
                        letterSpacing = 1.sp
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(4.dp))
                            .background(TechSlate700)
                            .padding(horizontal = 6.dp, vertical = 2.dp)
                    ) {
                        Text(
                            text = deviceName,
                            fontSize = 9.sp,
                            fontFamily = FontFamily.Monospace,
                            fontWeight = FontWeight.Bold,
                            color = TechWhite
                        )
                    }
                }

                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    modifier = Modifier.padding(top = 2.dp)
                ) {
                    Box(
                        modifier = Modifier
                            .size(7.dp)
                            .clip(CircleShape)
                            .background(corStatus)
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = rotuloStatus,
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        color = corStatus
                    )
                    Text(
                        text = if (isMonitoring) " • Escuta Ativa" else " • Em Pausa",
                        fontSize = 11.sp,
                        color = if (isMonitoring) EmeraldLive else AmberWarn
                    )
                }
            }

            Row(verticalAlignment = Alignment.CenterVertically) {
                // Botão para Pausar / Retomar a amostragem do microfone
                IconButton(
                    onClick = onToggleMonitoring,
                    modifier = Modifier
                        .size(36.dp)
                        .testTag("btn_toggle_play_pause")
                ) {
                    Icon(
                        imageVector = if (isMonitoring) Icons.Default.Pause else Icons.Default.PlayArrow,
                        contentDescription = "Pausar ou Retomar Monitoramento",
                        tint = if (isMonitoring) CyanNeon else AmberWarn,
                        modifier = Modifier.size(20.dp)
                    )
                }

                Spacer(modifier = Modifier.width(4.dp))

                // Botão de alternância do Modo Offline (cache local)
                Box(
                    modifier = Modifier
                        .clip(RoundedCornerShape(10.dp))
                        .background(
                            if (connectionStatus == StatusConexaoEsp32.MODO_OFFLINE) AmberWarn.copy(alpha = 0.2f)
                            else TechSlate700
                        )
                        .clickable { onToggleOffline() }
                        .padding(horizontal = 10.dp, vertical = 6.dp)
                        .testTag("btn_toggle_offline"),
                    contentAlignment = Alignment.Center
                ) {
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Icon(
                            imageVector = if (connectionStatus == StatusConexaoEsp32.MODO_OFFLINE) Icons.Default.CloudOff else Icons.Default.CloudDone,
                            contentDescription = "Alternar Modo Offline",
                            tint = if (connectionStatus == StatusConexaoEsp32.MODO_OFFLINE) AmberWarn else EmeraldLive,
                            modifier = Modifier.size(16.dp)
                        )
                        Spacer(modifier = Modifier.width(4.dp))
                        Text(
                            text = if (connectionStatus == StatusConexaoEsp32.MODO_OFFLINE) "Offline" else "Online",
                            fontSize = 11.sp,
                            fontWeight = FontWeight.Bold,
                            color = TechWhite
                        )
                    }
                }
            }
        }

        // Faixa informativa exibida quando o modo offline está em vigor
        AnimatedVisibility(visible = connectionStatus == StatusConexaoEsp32.MODO_OFFLINE) {
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .padding(top = 8.dp)
                    .clip(RoundedCornerShape(8.dp))
                    .background(AmberWarn.copy(alpha = 0.15f))
                    .padding(horizontal = 10.dp, vertical = 6.dp)
            ) {
                Row(verticalAlignment = Alignment.CenterVertically) {
                    Icon(
                        imageVector = Icons.Default.Sync,
                        contentDescription = null,
                        tint = AmberWarn,
                        modifier = Modifier.size(14.dp)
                    )
                    Spacer(modifier = Modifier.width(6.dp))
                    Text(
                        text = "Modo Offline ativo: histórico e picos acústicos preservados em cache local.",
                        fontSize = 11.sp,
                        color = AmberWarn
                    )
                }
            }
        }
    }
}
