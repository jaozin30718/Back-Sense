package com.example.ui.screens

import android.os.Build
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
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
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Delete
import androidx.compose.material.icons.filled.NotificationsActive
import androidx.compose.material.icons.filled.Save
import androidx.compose.material.icons.filled.Search
import androidx.compose.material.icons.filled.SettingsInputAntenna
import androidx.compose.material.icons.filled.Tune
import androidx.compose.material3.Button
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Slider
import androidx.compose.material3.SliderDefaults
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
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
import com.example.model.ConfiguracaoEsp32
import com.example.model.ConfiguracaoLimiarRuido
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
 * Tela de ajustes do ESP-32 e microfone: calibração de ganho, limiares de alerta,
 * parâmetros de broker/tópicos MQTT, alternância de simulação e console de pacotes.
 */
@Composable
fun Esp32SettingsScreen(
    esp32Config: ConfiguracaoEsp32,
    thresholdConfig: ConfiguracaoLimiarRuido,
    packetLogs: List<String>,
    isDiscovering: Boolean = false,
    onDiscoverServer: () -> Unit = {},
    onSaveEsp32Config: (ConfiguracaoEsp32) -> Unit,
    onSaveThresholdConfig: (ConfiguracaoLimiarRuido) -> Unit,
    onTestPushAlert: () -> Unit,
    onClearLogs: () -> Unit,
    modifier: Modifier = Modifier
) {
    var nomeDispositivo by remember(esp32Config) { mutableStateOf(esp32Config.nomeDispositivo) }
    var servidorBroker by remember(esp32Config) { mutableStateOf(esp32Config.servidorBroker) }
    var portaBroker by remember(esp32Config) { mutableStateOf(esp32Config.portaBroker.toString()) }
    var portaMqtt by remember(esp32Config) { mutableStateOf(esp32Config.portaMqtt.toString()) }
    var topicoRuido by remember(esp32Config) { mutableStateOf(esp32Config.topicoRuido) }
    var ganhoOffsetMicrofone by remember(esp32Config) { mutableStateOf(esp32Config.ganhoCalibracaoMicrofoneDb) }
    var usarMqttDireto by remember(esp32Config) { mutableStateOf(esp32Config.usarMqttDireto) }
    var modoSimuladoAtivo by remember(esp32Config) { mutableStateOf(esp32Config.modoSimuladoAtivo) }
    var descobertaAutomaticaAtiva by remember(esp32Config) { mutableStateOf(esp32Config.descobertaAutomaticaAtiva) }

    var limiarAviso by remember(thresholdConfig) { mutableStateOf(thresholdConfig.limiarAvisoDb) }
    var limiarCritico by remember(thresholdConfig) { mutableStateOf(thresholdConfig.limiarCriticoDb) }
    var alertasAtivos by remember(thresholdConfig) { mutableStateOf(thresholdConfig.alertasAtivos) }
    var vibracaoAtiva by remember(thresholdConfig) { mutableStateOf(thresholdConfig.vibracaoAtiva) }

    var mensagemSucessoSalvo by remember { mutableStateOf(false) }

    // Gerenciador de permissão de notificação em tempo de execução para Android 13+
    val lancadorPermissao = rememberLauncherForActivityResult(
        contract = ActivityResultContracts.RequestPermission(),
        onResult = { permissaoConcedida ->
            if (permissaoConcedida) onTestPushAlert()
        }
    )

    LazyColumn(
        modifier = modifier
            .fillMaxSize()
            .padding(horizontal = 16.dp),
        verticalArrangement = Arrangement.spacedBy(16.dp),
        contentPadding = PaddingValues(top = 12.dp, bottom = 24.dp)
    ) {
        // Seção: Calibração de Sensibilidade do Microfone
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
                    Icon(Icons.Default.Tune, contentDescription = null, tint = CyanNeon)
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = "CALIBRAÇÃO DE SENSIBILIDADE DO MICROFONE",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = CyanNeon
                    )
                }

                Spacer(modifier = Modifier.height(10.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Offset de Ganho (dB)", fontSize = 12.sp, color = TechSlate400)
                    Text(
                        text = String.format("%+.1f dB", ganhoOffsetMicrofone),
                        fontSize = 14.sp,
                        fontWeight = FontWeight.Bold,
                        fontFamily = FontFamily.Monospace,
                        color = CyanNeon
                    )
                }

                Slider(
                    value = ganhoOffsetMicrofone,
                    onValueChange = { ganhoOffsetMicrofone = (it * 10).toInt() / 10f },
                    valueRange = -10f..10f,
                    colors = SliderDefaults.colors(
                        thumbColor = CyanNeon,
                        activeTrackColor = CyanNeon,
                        inactiveTrackColor = TechSlate700
                    ),
                    modifier = Modifier.testTag("slider_mic_offset")
                )

                Text(
                    text = "Ajuste o ganho caso o microfone físico no ESP-32 reporte valores acima ou abaixo do padrão medido.",
                    fontSize = 10.sp,
                    color = TechSlate400
                )
            }
        }

        // Seção: Limiares de Alerta de Ruído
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
                    Icon(Icons.Default.NotificationsActive, contentDescription = null, tint = CoralAlarm)
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = "LIMIARES DE ALERTA DE RUÍDO",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = CoralAlarm
                    )
                }

                Spacer(modifier = Modifier.height(12.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Limiar de Aviso (Atenção)", fontSize = 12.sp, color = TechWhite)
                    Text("${limiarAviso.toInt()} dB", fontSize = 13.sp, fontWeight = FontWeight.Bold, color = AmberWarn)
                }

                Slider(
                    value = limiarAviso,
                    onValueChange = { limiarAviso = it },
                    valueRange = 55f..85f,
                    colors = SliderDefaults.colors(thumbColor = AmberWarn, activeTrackColor = AmberWarn, inactiveTrackColor = TechSlate700)
                )

                Spacer(modifier = Modifier.height(6.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text("Limiar Crítico (Norma NR-15)", fontSize = 12.sp, color = TechWhite)
                    Text("${limiarCritico.toInt()} dB", fontSize = 13.sp, fontWeight = FontWeight.Bold, color = CoralAlarm)
                }

                Slider(
                    value = limiarCritico,
                    onValueChange = { limiarCritico = it },
                    valueRange = 75f..105f,
                    colors = SliderDefaults.colors(thumbColor = CoralAlarm, activeTrackColor = CoralAlarm, inactiveTrackColor = TechSlate700)
                )

                Spacer(modifier = Modifier.height(8.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text("Vibração ao Notificar", fontSize = 12.sp, color = TechWhite)
                    Switch(
                        checked = vibracaoAtiva,
                        onCheckedChange = { vibracaoAtiva = it },
                        colors = SwitchDefaults.colors(checkedTrackColor = CyanNeon, checkedThumbColor = Color.Black)
                    )
                }

                Spacer(modifier = Modifier.height(10.dp))

                Button(
                    onClick = {
                        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                            lancadorPermissao.launch(android.Manifest.permission.POST_NOTIFICATIONS)
                        } else {
                            onTestPushAlert()
                        }
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = TechSlate700, contentColor = TechWhite),
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(44.dp)
                        .testTag("btn_test_noise_push")
                ) {
                    Icon(Icons.Default.NotificationsActive, contentDescription = null, modifier = Modifier.size(16.dp), tint = CoralAlarm)
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Disparar Teste de Push (89 dB)", fontSize = 12.sp, fontWeight = FontWeight.Bold)
                }
            }
        }

        // Seção: Integração e Comunicação do ESP-32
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
                    Icon(Icons.Default.SettingsInputAntenna, contentDescription = null, tint = CyanNeon)
                    Spacer(modifier = Modifier.width(8.dp))
                    Text(
                        text = "SERVIDOR BACKSENSE 2.0 (WEBSOCKET & MQTT)",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = CyanNeon
                    )
                }

                Spacer(modifier = Modifier.height(10.dp))

                OutlinedTextField(
                    value = nomeDispositivo,
                    onValueChange = { nomeDispositivo = it },
                    label = { Text("Nome do Sistema / Ambiente") },
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = CyanNeon,
                        unfocusedBorderColor = TechSlate700,
                        focusedTextColor = TechWhite,
                        unfocusedTextColor = TechWhite
                    ),
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth()
                )

                Spacer(modifier = Modifier.height(8.dp))

                OutlinedTextField(
                    value = topicoRuido,
                    onValueChange = { topicoRuido = it },
                    label = { Text("Nó Monitorado (GLOBAL ou Nó A, Nó B...)") },
                    colors = OutlinedTextFieldDefaults.colors(
                        focusedBorderColor = CyanNeon,
                        unfocusedBorderColor = TechSlate700,
                        focusedTextColor = TechWhite,
                        unfocusedTextColor = TechWhite
                    ),
                    singleLine = true,
                    modifier = Modifier.fillMaxWidth()
                )

                Spacer(modifier = Modifier.height(8.dp))

                Row(modifier = Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    OutlinedTextField(
                        value = servidorBroker,
                        onValueChange = { servidorBroker = it },
                        label = { Text("IP do Servidor PC") },
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = CyanNeon,
                            unfocusedBorderColor = TechSlate700,
                            focusedTextColor = TechWhite,
                            unfocusedTextColor = TechWhite
                        ),
                        singleLine = true,
                        modifier = Modifier.weight(2f)
                    )

                    OutlinedTextField(
                        value = portaBroker,
                        onValueChange = { portaBroker = it },
                        label = { Text("Porta WS") },
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = CyanNeon,
                            unfocusedBorderColor = TechSlate700,
                            focusedTextColor = TechWhite,
                            unfocusedTextColor = TechWhite
                        ),
                        singleLine = true,
                        modifier = Modifier.weight(1f)
                    )

                    OutlinedTextField(
                        value = portaMqtt,
                        onValueChange = { portaMqtt = it },
                        label = { Text("MQTT") },
                        colors = OutlinedTextFieldDefaults.colors(
                            focusedBorderColor = CyanNeon,
                            unfocusedBorderColor = TechSlate700,
                            focusedTextColor = TechWhite,
                            unfocusedTextColor = TechWhite
                        ),
                        singleLine = true,
                        modifier = Modifier.weight(0.9f)
                    )
                }

                Spacer(modifier = Modifier.height(8.dp))

                OutlinedButton(
                    onClick = onDiscoverServer,
                    enabled = !isDiscovering && !modoSimuladoAtivo,
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(42.dp)
                        .testTag("btn_discover_server")
                ) {
                    if (isDiscovering) {
                        CircularProgressIndicator(
                            modifier = Modifier.size(16.dp),
                            strokeWidth = 2.dp,
                            color = CyanNeon
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Text("Procurando servidor na rede...", fontSize = 12.sp, fontWeight = FontWeight.Bold, color = CyanNeon)
                    } else {
                        Icon(Icons.Default.Search, contentDescription = null, modifier = Modifier.size(16.dp), tint = CyanNeon)
                        Spacer(modifier = Modifier.width(6.dp))
                        Text("Procurar Servidor na Rede (Auto-IP)", fontSize = 12.sp, fontWeight = FontWeight.Bold, color = CyanNeon)
                    }
                }

                Spacer(modifier = Modifier.height(10.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Descoberta Automática de IP (UDP :5008)", fontSize = 12.sp, fontWeight = FontWeight.Bold, color = TechWhite)
                        Text("Localiza automaticamente o servidor BackSense 2.0 na rede Wi-Fi ao abrir ou perder conexão", fontSize = 10.sp, color = TechSlate400)
                    }

                    Switch(
                        checked = descobertaAutomaticaAtiva,
                        onCheckedChange = { descobertaAutomaticaAtiva = it },
                        colors = SwitchDefaults.colors(checkedTrackColor = CyanNeon, checkedThumbColor = Color.Black)
                    )
                }

                Spacer(modifier = Modifier.height(10.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Conectar via Broker MQTT Direto (:1883)", fontSize = 12.sp, fontWeight = FontWeight.Bold, color = TechWhite)
                        Text("Usa TCP MQTT nativo p/ telemetria, alertas e comandos P2P; desligado usa WebSocket (:8080)", fontSize = 10.sp, color = TechSlate400)
                    }

                    Switch(
                        checked = usarMqttDireto,
                        onCheckedChange = { usarMqttDireto = it },
                        colors = SwitchDefaults.colors(checkedTrackColor = CyanNeon, checkedThumbColor = Color.Black)
                    )
                }

                Spacer(modifier = Modifier.height(10.dp))

                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Column(modifier = Modifier.weight(1f)) {
                        Text("Modo Simulação Local (Sem Servidor)", fontSize = 12.sp, fontWeight = FontWeight.Bold, color = TechWhite)
                        Text("Gera picos simulados localmente para testes sem o BackSense 2.0", fontSize = 10.sp, color = TechSlate400)
                    }

                    Switch(
                        checked = modoSimuladoAtivo,
                        onCheckedChange = { modoSimuladoAtivo = it },
                        colors = SwitchDefaults.colors(checkedTrackColor = CyanNeon, checkedThumbColor = Color.Black)
                    )
                }

                Spacer(modifier = Modifier.height(12.dp))

                Button(
                    onClick = {
                        val porta = portaBroker.toIntOrNull() ?: 8080
                        val pMqtt = portaMqtt.toIntOrNull() ?: 1883
                        onSaveEsp32Config(
                            esp32Config.copy(
                                nomeDispositivo = nomeDispositivo,
                                servidorBroker = servidorBroker,
                                portaBroker = porta,
                                portaMqtt = pMqtt,
                                topicoRuido = topicoRuido,
                                ganhoCalibracaoMicrofoneDb = ganhoOffsetMicrofone,
                                usarMqttDireto = usarMqttDireto,
                                modoSimuladoAtivo = modoSimuladoAtivo,
                                descobertaAutomaticaAtiva = descobertaAutomaticaAtiva
                            )
                        )
                        onSaveThresholdConfig(
                            thresholdConfig.copy(
                                limiarAvisoDb = limiarAviso,
                                limiarCriticoDb = limiarCritico,
                                alertasAtivos = alertasAtivos,
                                vibracaoAtiva = vibracaoAtiva
                            )
                        )
                        mensagemSucessoSalvo = true
                    },
                    colors = ButtonDefaults.buttonColors(containerColor = CyanNeon, contentColor = Color.Black),
                    shape = RoundedCornerShape(10.dp),
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(46.dp)
                        .testTag("btn_save_esp32_config")
                ) {
                    Icon(Icons.Default.Save, contentDescription = null, modifier = Modifier.size(16.dp))
                    Spacer(modifier = Modifier.width(6.dp))
                    Text("Salvar Configurações", fontWeight = FontWeight.Bold)
                }

                if (mensagemSucessoSalvo) {
                    Text(
                        text = "Configurações do circuito e limiares salvas com sucesso!",
                        fontSize = 11.sp,
                        color = EmeraldLive,
                        modifier = Modifier.padding(top = 6.dp)
                    )
                }
            }
        }

        // Seção: Registro de Pacotes do Microfone
        item {
            Column(
                modifier = Modifier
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
                    Text(
                        text = "LOG DE PACOTES ACÚSTICOS",
                        fontSize = 11.sp,
                        fontWeight = FontWeight.Bold,
                        letterSpacing = 1.sp,
                        color = TechSlate400
                    )
                    Spacer(modifier = Modifier.weight(1f))
                    IconButton(onClick = onClearLogs, modifier = Modifier.size(24.dp)) {
                        Icon(Icons.Default.Delete, contentDescription = "Limpar", tint = TechSlate400, modifier = Modifier.size(16.dp))
                    }
                }

                Spacer(modifier = Modifier.height(8.dp))

                Box(
                    modifier = Modifier
                        .fillMaxWidth()
                        .height(130.dp)
                        .clip(RoundedCornerShape(8.dp))
                        .background(TechSlate800)
                        .padding(8.dp)
                ) {
                    if (packetLogs.isEmpty()) {
                        Text("Aguardando pacotes...", fontSize = 11.sp, color = TechSlate400)
                    } else {
                        LazyColumn(verticalArrangement = Arrangement.spacedBy(4.dp)) {
                            items(packetLogs) { log ->
                                Text(
                                    text = log,
                                    fontSize = 10.sp,
                                    fontFamily = FontFamily.Monospace,
                                    color = when {
                                        log.contains("Crítico") || log.contains("8") -> CoralAlarm
                                        log.contains("MIC") || log.contains("[AUTO-IP]") -> CyanNeon
                                        else -> TechWhite
                                    }
                                )
                            }
                        }
                    }
                }
            }
        }
    }
}
