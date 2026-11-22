package com.example.ui.screens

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
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.filled.ClearAll
import androidx.compose.material.icons.filled.Hearing
import androidx.compose.material.icons.filled.Warning
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.Icon
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.remember
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.example.model.AlertaRuido
import com.example.model.SeveridadeRuido
import com.example.ui.theme.AmberWarn
import com.example.ui.theme.CoralAlarm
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
 * Tela de listagem e gerenciamento de ocorrências de ruído excessivo,
 * permitindo ao operador auditar picos sonoros e reconhecer ou limpar alertas.
 */
@Composable
fun NoiseAlertsScreen(
    alerts: List<AlertaRuido>,
    onAcknowledgeAlert: (String) -> Unit,
    onClearAll: () -> Unit,
    modifier: Modifier = Modifier
) {
    val formatadorDataHora = remember { SimpleDateFormat("HH:mm:ss • dd/MM", Locale.getDefault()) }

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(14.dp),
        contentPadding = PaddingValues(top = 12.dp, bottom = 24.dp)
    ) {
        item {
            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.SpaceBetween
            ) {
                Column {
                    Text(
                        text = "ALERTAS DE EXCESSO DE RUÍDO",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = CoralAlarm
                    )
                    Text(
                        text = "${alerts.count { !it.estaReconhecido }} picos não reconhecidos",
                        fontSize = 11.sp,
                        color = TechSlate400
                    )
                }

                if (alerts.isNotEmpty()) {
                    OutlinedButton(
                        onClick = onClearAll,
                        colors = ButtonDefaults.outlinedButtonColors(contentColor = TechSlate400),
                        shape = RoundedCornerShape(8.dp),
                        modifier = Modifier.testTag("btn_clear_alerts")
                    ) {
                        Icon(Icons.Default.ClearAll, contentDescription = null, modifier = Modifier.size(16.dp))
                        Spacer(modifier = Modifier.width(4.dp))
                        Text("Limpar", fontSize = 11.sp)
                    }
                }
            }
        }

        if (alerts.isEmpty()) {
            item {
                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(200.dp)
                        .clip(RoundedCornerShape(18.dp))
                        .background(TechSlate850),
                    contentAlignment = Alignment.Center
                ) {
                    Column(horizontalAlignment = Alignment.CenterHorizontally) {
                        Icon(
                            imageVector = Icons.Default.Hearing,
                            contentDescription = null,
                            tint = EmeraldLive,
                            modifier = Modifier.size(42.dp)
                        )
                        Spacer(modifier = Modifier.height(10.dp))
                        Text(
                            text = "Nenhum excesso acústico registrado",
                            fontWeight = FontWeight.Bold,
                            fontSize = 13.sp,
                            color = TechWhite
                        )
                        Text(
                            text = "O microfone do ESP-32 não detectou picos acima do limiar configurado.",
                            fontSize = 11.sp,
                            color = TechSlate400
                        )
                    }
                }
            }
        } else {
            items(alerts) { alerta ->
                val corSeveridade = if (alerta.severidade == SeveridadeRuido.CRITICO) CoralAlarm else AmberWarn

                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .clip(RoundedCornerShape(16.dp))
                        .background(TechSlate850)
                        .border(
                            width = 1.dp,
                            color = if (!alerta.estaReconhecido) corSeveridade.copy(alpha = 0.5f) else TechSlate700,
                            shape = RoundedCornerShape(16.dp)
                        )
                        .padding(14.dp)
                        .testTag("alert_item_${alerta.identificador}")
                ) {
                    Row(
                        modifier = Modifier.fillMaxWidth(),
                        verticalAlignment = Alignment.Top
                    ) {
                        Box(
                            modifier = Modifier
                                .size(38.dp)
                                .clip(CircleShape)
                                .background(corSeveridade.copy(alpha = 0.2f)),
                            contentAlignment = Alignment.Center
                        ) {
                            Icon(
                                imageVector = Icons.Default.Warning,
                                contentDescription = null,
                                tint = corSeveridade,
                                modifier = Modifier.size(20.dp)
                            )
                        }

                        Spacer(modifier = Modifier.width(12.dp))

                        Column(modifier = Modifier.weight(1f)) {
                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Text(
                                    text = alerta.titulo,
                                    fontWeight = FontWeight.Bold,
                                    fontSize = 13.sp,
                                    color = TechWhite
                                )

                                Text(
                                    text = formatadorDataHora.format(Date(alerta.carimboTempo)),
                                    fontSize = 10.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = TechSlate400
                                )
                            }

                            Spacer(modifier = Modifier.height(3.dp))

                            Text(
                                text = alerta.mensagem,
                                fontSize = 11.sp,
                                color = TechSlate400
                            )

                            Spacer(modifier = Modifier.height(8.dp))

                            Row(
                                modifier = Modifier.fillMaxWidth(),
                                verticalAlignment = Alignment.CenterVertically,
                                horizontalArrangement = Arrangement.SpaceBetween
                            ) {
                                Box(
                                    modifier = Modifier
                                        .clip(RoundedCornerShape(4.dp))
                                        .background(if (alerta.estaReconhecido) TechSlate700 else corSeveridade.copy(alpha = 0.2f))
                                        .padding(horizontal = 6.dp, vertical = 2.dp)
                                ) {
                                    Text(
                                        text = if (alerta.estaReconhecido) "RECONHECIDO" else "ATIVO",
                                        fontSize = 9.sp,
                                        fontWeight = FontWeight.Bold,
                                        color = if (alerta.estaReconhecido) TechSlate400 else corSeveridade
                                    )
                                }

                                if (!alerta.estaReconhecido) {
                                    Box(
                                        modifier = Modifier
                                            .clip(RoundedCornerShape(6.dp))
                                            .background(TechSlate800)
                                            .border(1.dp, TechSlate700, RoundedCornerShape(6.dp))
                                            .clickable { onAcknowledgeAlert(alerta.identificador) }
                                            .padding(horizontal = 10.dp, vertical = 4.dp)
                                    ) {
                                        Row(verticalAlignment = Alignment.CenterVertically) {
                                            Icon(
                                                imageVector = Icons.Default.Check,
                                                contentDescription = null,
                                                tint = EmeraldLive,
                                                modifier = Modifier.size(12.dp)
                                            )
                                            Spacer(modifier = Modifier.width(4.dp))
                                            Text(
                                                text = "Reconhecer",
                                                fontSize = 11.sp,
                                                fontWeight = FontWeight.Bold,
                                                color = TechWhite
                                            )
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
