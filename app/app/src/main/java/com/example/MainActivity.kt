package com.example

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.viewModels
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.statusBars
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.material3.Badge
import androidx.compose.material3.BadgedBox
import androidx.compose.material3.Icon
import androidx.compose.material3.NavigationBar
import androidx.compose.material3.NavigationBarItem
import androidx.compose.material3.NavigationBarItemDefaults
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.sp
import com.example.ui.components.StatusHeader
import com.example.ui.navigation.AppDestination
import com.example.ui.screens.Esp32SettingsScreen
import com.example.ui.screens.NoiseAlertsScreen
import com.example.ui.screens.NoiseHistoryScreen
import com.example.ui.screens.SoundDashboardScreen
import com.example.ui.theme.CoralAlarm
import com.example.ui.theme.CyanNeon
import com.example.ui.theme.MyApplicationTheme
import com.example.ui.theme.TechSlate400
import com.example.ui.theme.TechSlate850
import com.example.ui.theme.TechSlate900

/**
 * Atividade principal do aplicativo Android.
 * Inicializa a exibição em tela cheia (Edge-to-Edge) e renderiza a árvore Compose com o tema escuro industrial.
 */
class MainActivity : ComponentActivity() {

    // ViewModel injetado para gerenciamento do ciclo de vida e estado
    private val modeloVisao: MainViewModel by viewModels()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()

        setContent {
            MyApplicationTheme {
                EstruturaPrincipalAplicativo(viewModel = modeloVisao)
            }
        }
    }
}

/**
 * Estrutura visual base (Scaffold) com barra de status superior,
 * barra de navegação inferior e transições animadas entre as telas.
 */
@Composable
fun EstruturaPrincipalAplicativo(viewModel: MainViewModel) {
    // Coleta dos fluxos de dados do ViewModel como estado reativo do Compose
    val destinoAtual by viewModel.destinoAtual.collectAsState()
    val statusConexao by viewModel.statusConexao.collectAsState()
    val configuracaoEsp32 by viewModel.configuracaoEsp32.collectAsState()
    val leituraRuido by viewModel.leituraRuido.collectAsState()
    val configuracaoLimiar by viewModel.configuracaoLimiar.collectAsState()
    val alertas by viewModel.alertas.collectAsState()
    val estaMonitorando by viewModel.estaMonitorando.collectAsState()
    val registrosPacotes by viewModel.registrosPacotes.collectAsState()
    val buscandoServidor by viewModel.buscandoServidor.collectAsState()

    val quantidadeAlertasPendentes = alertas.count { !it.estaReconhecido }

    // Intercepta o botão voltar nativo em telas secundárias para retornar ao decibelímetro
    if (destinoAtual != AppDestination.DASHBOARD) {
        BackHandler {
            viewModel.navegarPara(AppDestination.DASHBOARD)
        }
    }

    Scaffold(
        modifier = Modifier
            .fillMaxSize()
            .background(TechSlate900)
            .windowInsetsPadding(WindowInsets.statusBars),
        topBar = {
            // Barra superior com status da conexão do ESP-32, pausa e modo offline
            StatusHeader(
                connectionStatus = statusConexao,
                deviceName = configuracaoEsp32.nomeDispositivo,
                isMonitoring = estaMonitorando,
                onToggleMonitoring = { viewModel.alternarMonitoramento() },
                onToggleOffline = { viewModel.alternarModoOffline() }
            )
        },
        bottomBar = {
            // Barra de navegação inferior com 4 abas e emblema de alerta sonoro
            NavigationBar(
                containerColor = TechSlate850,
                contentColor = CyanNeon,
                modifier = Modifier
                    .windowInsetsPadding(WindowInsets.navigationBars)
                    .testTag("bottom_nav_bar")
            ) {
                AppDestination.entries.forEach { destino ->
                    val estaSelecionado = destinoAtual == destino

                    NavigationBarItem(
                        selected = estaSelecionado,
                        onClick = { viewModel.navegarPara(destino) },
                        icon = {
                            if (destino == AppDestination.ALERTS && quantidadeAlertasPendentes > 0) {
                                BadgedBox(
                                    badge = {
                                        Badge(
                                            containerColor = CoralAlarm,
                                            contentColor = Color.White
                                        ) {
                                            Text(
                                                text = "$quantidadeAlertasPendentes",
                                                fontWeight = FontWeight.Bold,
                                                fontSize = 9.sp
                                            )
                                        }
                                    }
                                ) {
                                    Icon(
                                        imageVector = destino.icon,
                                        contentDescription = destino.title
                                    )
                                }
                            } else {
                                Icon(
                                    imageVector = destino.icon,
                                    contentDescription = destino.title
                                )
                            }
                        },
                        label = {
                            Text(
                                text = destino.title,
                                fontSize = 10.sp,
                                fontWeight = if (estaSelecionado) FontWeight.Bold else FontWeight.Normal
                            )
                        },
                        colors = NavigationBarItemDefaults.colors(
                            selectedIconColor = Color.Black,
                            selectedTextColor = CyanNeon,
                            indicatorColor = CyanNeon,
                            unselectedIconColor = TechSlate400,
                            unselectedTextColor = TechSlate400
                        ),
                        modifier = Modifier.testTag("nav_item_${destino.route}")
                    )
                }
            }
        }
    ) { preenchimentoInterno ->
        Box(
            modifier = Modifier
                .fillMaxSize()
                .background(TechSlate900)
                .padding(preenchimentoInterno)
        ) {
            // Transição animada de esmaecimento ao alternar de tela
            AnimatedContent(
                targetState = destinoAtual,
                transitionSpec = { fadeIn() togetherWith fadeOut() },
                label = "transicaoTelasRuido"
            ) { telaAlvo ->
                when (telaAlvo) {
                    AppDestination.DASHBOARD -> SoundDashboardScreen(
                        reading = leituraRuido,
                        alerts = alertas,
                        connectionStatus = statusConexao,
                        serverAddress = "${configuracaoEsp32.hostLimpo()}:${if (configuracaoEsp32.usarMqttDireto) configuracaoEsp32.portaMqtt else configuracaoEsp32.portaBroker}",
                        isSimulated = configuracaoEsp32.modoSimuladoAtivo,
                        isDiscovering = buscandoServidor,
                        onSelectNode = { viewModel.selecionarNoBackSense(it) },
                        onRemoteCommand = { alvo, acao, valor -> viewModel.enviarComandoRemotoEsp(alvo, acao, valor) },
                        onReconnect = { viewModel.reconectarServidor() },
                        onDiscoverServer = { viewModel.procurarServidorNaRede() },
                        onNavigateToSettings = { viewModel.navegarPara(AppDestination.SETTINGS) },
                        onResetStats = { viewModel.resetarEstatisticas() },
                        onNavigateToAlerts = { viewModel.navegarPara(AppDestination.ALERTS) }
                    )

                    AppDestination.HISTORY -> NoiseHistoryScreen(
                        reading = leituraRuido,
                        onInjectTestDb = { viewModel.injetarDecibeisTeste(it) }
                    )

                    AppDestination.ALERTS -> NoiseAlertsScreen(
                        alerts = alertas,
                        onAcknowledgeAlert = { viewModel.reconhecerAlerta(it) },
                        onClearAll = { viewModel.limparTodosAlertas() }
                    )

                    AppDestination.SETTINGS -> Esp32SettingsScreen(
                        esp32Config = configuracaoEsp32,
                        thresholdConfig = configuracaoLimiar,
                        packetLogs = registrosPacotes,
                        isDiscovering = buscandoServidor,
                        onDiscoverServer = { viewModel.procurarServidorNaRede() },
                        onSaveEsp32Config = { viewModel.salvarConfiguracaoEsp32(it) },
                        onSaveThresholdConfig = { viewModel.salvarConfiguracaoLimiar(it) },
                        onTestPushAlert = { viewModel.dispararAlertaTeste() },
                        onClearLogs = { viewModel.limparLogs() }
                    )
                }
            }
        }
    }
}
