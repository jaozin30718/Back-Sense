package com.example.data

import android.content.Context
import com.example.model.AlertaRuido
import com.example.model.CategoriaRuido
import com.example.model.ConfiguracaoEsp32
import com.example.model.ConfiguracaoLimiarRuido
import com.example.model.LeituraRuido
import com.example.model.PontoHistoricoRuido
import com.example.model.SeveridadeRuido
import com.example.model.StatusConexaoEsp32
import com.example.model.TelemetriaBackSense
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.RequestBody.Companion.toRequestBody
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONObject
import java.util.UUID
import java.util.concurrent.TimeUnit
import kotlin.math.log10
import kotlin.math.pow
import kotlin.math.sin
import kotlin.random.Random

/**
 * Repositório central integrado ao BackSense 2.0 (`07_BackSense`):
 * consome telemetria em tempo real via WebSocket (`/ws/telemetry`),
 * histórico de alertas NR-15 via HTTP (`/api/reports`), e mantém
 * modo simulado ou offline como fallback configurável.
 */
class NoiseRepository(
    contexto: Context,
    private val assistenteNotificacao: NotificationHelper,
    private val escopoCorrotina: CoroutineScope
) {
    private val prefs = contexto.getSharedPreferences("backsense_prefs", Context.MODE_PRIVATE)

    private val clienteOkHttp = OkHttpClient.Builder()
        .readTimeout(0, TimeUnit.MILLISECONDS) // WebSocket contínuo sem timeout de leitura ociosa
        .connectTimeout(8, TimeUnit.SECONDS)
        .writeTimeout(10, TimeUnit.SECONDS)
        .pingInterval(25, TimeUnit.SECONDS)
        .retryOnConnectionFailure(true)
        .build()

    private val clienteHttpCurto = OkHttpClient.Builder()
        .readTimeout(4, TimeUnit.SECONDS)
        .connectTimeout(3, TimeUnit.SECONDS)
        .build()

    private var webSocketAtivo: WebSocket? = null
    private val mqttClient = BackSenseMqttClient(
        scope = escopoCorrotina,
        onConnectionChanged = { conectado, motivo ->
            escopoCorrotina.launch(Dispatchers.Main.immediate) {
                if (!_configuracaoEsp32.value.usarMqttDireto ||
                    _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE
                ) return@launch
                if (conectado) {
                    falhasConsecutivasWs = 0
                    pararDescobertaContinua()
                    _buscandoServidor.value = false
                    _statusConexao.value = StatusConexaoEsp32.CONECTADO
                    val cfg = _configuracaoEsp32.value
                    registrarLogPacote("[MQTT] Conectado a ${cfg.hostLimpo()}:${cfg.portaMqtt}")
                } else {
                    _statusConexao.value = StatusConexaoEsp32.DESCONECTADO
                    registrarLogPacote("[MQTT] Desconectado (${motivo ?: "reconectando..."})")
                    iniciarDescobertaContinua()
                }
            }
        },
        onMessageReceived = { topic, payload ->
            tratarMensagemMqttRecebida(topic, payload)
        }
    )
    private val serverDiscovery = BackSenseServerDiscovery(contexto)
    private var tarefaTelemetria: Job? = null
    private var tarefaReconexao: Job? = null
    private var tarefaDescoberta: Job? = null
    private var tarefaBuscaInicial: Job? = null
    @Volatile
    private var wsSessaoSeq = 0L
    private var falhasConsecutivasWs = 0
    private var ultimoTriggerBssrMs = 0L
    private var contadorPassos = 0L
    private var ultimoPontoGraficoMs = 0L
    private var ultimoLogMs = 0L

    private val _statusConexao = MutableStateFlow(StatusConexaoEsp32.DESCONECTADO)
    val statusConexao: StateFlow<StatusConexaoEsp32> = _statusConexao.asStateFlow()

    private val _buscandoServidor = MutableStateFlow(false)
    val buscandoServidor: StateFlow<Boolean> = _buscandoServidor.asStateFlow()

    private val _configuracaoEsp32 = MutableStateFlow(carregarConfigEsp32())
    val configuracaoEsp32: StateFlow<ConfiguracaoEsp32> = _configuracaoEsp32.asStateFlow()

    private val _configuracaoLimiar = MutableStateFlow(carregarConfigLimiar())
    val configuracaoLimiar: StateFlow<ConfiguracaoLimiarRuido> = _configuracaoLimiar.asStateFlow()

    private val _leituraRuido = MutableStateFlow(LeituraRuido())
    val leituraRuido: StateFlow<LeituraRuido> = _leituraRuido.asStateFlow()

    private val _alertas = MutableStateFlow<List<AlertaRuido>>(emptyList())
    val alertas: StateFlow<List<AlertaRuido>> = _alertas.asStateFlow()

    private val _estaMonitorando = MutableStateFlow(true)
    val estaMonitorando: StateFlow<Boolean> = _estaMonitorando.asStateFlow()

    private val _registrosPacotes = MutableStateFlow<List<String>>(emptyList())
    val registrosPacotes: StateFlow<List<String>> = _registrosPacotes.asStateFlow()

    init {
        iniciarHistoricoInicial()
        iniciarLoopTelemetria()
        aplicarModoDeOperacao()
    }

    private fun carregarConfigEsp32(): ConfiguracaoEsp32 {
        val padrao = ConfiguracaoEsp32()
        return ConfiguracaoEsp32(
            nomeDispositivo = prefs.getString("nome_disp", padrao.nomeDispositivo) ?: padrao.nomeDispositivo,
            servidorBroker = prefs.getString("host", padrao.servidorBroker) ?: padrao.servidorBroker,
            portaBroker = prefs.getInt("porta", padrao.portaBroker),
            portaMqtt = prefs.getInt("porta_mqtt", padrao.portaMqtt),
            topicoRuido = prefs.getString("no_alvo", padrao.topicoRuido) ?: padrao.topicoRuido,
            topicoAlerta = padrao.topicoAlerta,
            ganhoCalibracaoMicrofoneDb = prefs.getFloat("ganho_db", padrao.ganhoCalibracaoMicrofoneDb),
            utilizaWebSocket = true,
            usarMqttDireto = prefs.getBoolean("usar_mqtt_direto", padrao.usarMqttDireto),
            modoSimuladoAtivo = prefs.getBoolean("modo_simulado", padrao.modoSimuladoAtivo),
            descobertaAutomaticaAtiva = prefs.getBoolean("auto_descoberta", padrao.descobertaAutomaticaAtiva)
        )
    }

    private fun carregarConfigLimiar(): ConfiguracaoLimiarRuido {
        val padrao = ConfiguracaoLimiarRuido()
        return ConfiguracaoLimiarRuido(
            limiarAvisoDb = prefs.getFloat("limiar_aviso", padrao.limiarAvisoDb),
            limiarCriticoDb = prefs.getFloat("limiar_critico", padrao.limiarCriticoDb),
            alertasAtivos = prefs.getBoolean("alertas_ativos", padrao.alertasAtivos),
            vibracaoAtiva = prefs.getBoolean("vibracao_ativa", padrao.vibracaoAtiva),
            notificacaoHeadsUpAtiva = padrao.notificacaoHeadsUpAtiva
        )
    }

    private fun salvarConfigEsp32Prefs(cfg: ConfiguracaoEsp32) {
        prefs.edit()
            .putString("nome_disp", cfg.nomeDispositivo)
            .putString("host", cfg.servidorBroker)
            .putInt("porta", cfg.portaBroker)
            .putInt("porta_mqtt", cfg.portaMqtt)
            .putString("no_alvo", cfg.topicoRuido)
            .putFloat("ganho_db", cfg.ganhoCalibracaoMicrofoneDb)
            .putBoolean("usar_mqtt_direto", cfg.usarMqttDireto)
            .putBoolean("modo_simulado", cfg.modoSimuladoAtivo)
            .putBoolean("auto_descoberta", cfg.descobertaAutomaticaAtiva)
            .apply()
    }

    private fun salvarConfigLimiarPrefs(cfg: ConfiguracaoLimiarRuido) {
        prefs.edit()
            .putFloat("limiar_aviso", cfg.limiarAvisoDb)
            .putFloat("limiar_critico", cfg.limiarCriticoDb)
            .putBoolean("alertas_ativos", cfg.alertasAtivos)
            .putBoolean("vibracao_ativa", cfg.vibracaoAtiva)
            .apply()
    }

    private fun iniciarHistoricoInicial() {
        val agora = System.currentTimeMillis()
        if (_configuracaoEsp32.value.modoSimuladoAtivo) {
            val pontos = (20 downTo 0).map { i ->
                val v = (48f + sin(i * 0.3) * 5f).toFloat().coerceIn(30f, 110f)
                PontoHistoricoRuido(agora - i * 1000L, v)
            }
            val vals = pontos.map { it.decibeis }
            _leituraRuido.value = LeituraRuido(
                decibeisAtuais = vals.last(),
                decibeisPico = vals.maxOrNull() ?: 55f,
                decibeisMinimo = vals.minOrNull() ?: 42f,
                decibeisMaximo = vals.maxOrNull() ?: 55f,
                leqEquivalente = calcularLeq(vals),
                categoria = categorizarRuido(vals.last()),
                historicoPontos = pontos,
                ultimaAtualizacao = agora
            )
        } else {
            _leituraRuido.value = LeituraRuido(
                decibeisAtuais = 30.0f,
                decibeisPico = 30.0f,
                decibeisMinimo = 30.0f,
                decibeisMaximo = 30.0f,
                leqEquivalente = 30.0f,
                categoria = CategoriaRuido.SILENCIOSO,
                historicoPontos = emptyList(),
                ultimaAtualizacao = agora
            )
        }
    }

    private fun iniciarLoopTelemetria() {
        tarefaTelemetria?.cancel()
        tarefaTelemetria = escopoCorrotina.launch(Dispatchers.Default) {
            while (isActive) {
                delay(1000)
                contadorPassos++

                if (!_estaMonitorando.value || _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) {
                    continue
                }

                if (_configuracaoEsp32.value.modoSimuladoAtivo) {
                    simularAmostraMicrofone()
                }
            }
        }
    }

    private fun conectarCanalAtual() {
        val cfg = _configuracaoEsp32.value
        if (cfg.usarMqttDireto) {
            fecharWebSocketSilencioso()
            tarefaReconexao?.cancel()
            conectarBackSenseMqtt()
        } else {
            mqttClient.stop()
            conectarBackSenseWebSocket()
        }
    }

    private fun iniciarDescobertaContinua() {
        val cfg = _configuracaoEsp32.value
        if (!cfg.descobertaAutomaticaAtiva ||
            cfg.modoSimuladoAtivo ||
            _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE ||
            tarefaDescoberta?.isActive == true
        ) {
            return
        }
        tarefaDescoberta = serverDiscovery.iniciarEscutaContinua(escopoCorrotina) { descoberto ->
            escopoCorrotina.launch(Dispatchers.Main.immediate) {
                aplicarServidorDescoberto(descoberto, forcarReconexao = false)
            }
        }
    }

    private fun pararDescobertaContinua() {
        tarefaDescoberta?.cancel()
        tarefaDescoberta = null
    }

    private fun aplicarServidorDescoberto(
        descoberto: DescobertaServidorBackSense,
        forcarReconexao: Boolean
    ) {
        val cfgAtual = _configuracaoEsp32.value
        val mudouHostOuPortas = cfgAtual.hostLimpo() != descoberto.host ||
            cfgAtual.portaBroker != descoberto.portaWeb ||
            cfgAtual.portaMqtt != descoberto.portaMqtt

        if (mudouHostOuPortas) {
            val atualizada = cfgAtual.copy(
                servidorBroker = descoberto.host,
                portaBroker = descoberto.portaWeb,
                portaMqtt = descoberto.portaMqtt
            )
            _configuracaoEsp32.value = atualizada
            salvarConfigEsp32Prefs(atualizada)
            registrarLogPacote("[AUTO-IP] Servidor encontrado: ${descoberto.host} (WS:${descoberto.portaWeb} | MQTT:${descoberto.portaMqtt})")
        }

        if (_statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE || _configuracaoEsp32.value.modoSimuladoAtivo) {
            return
        }

        val agora = System.currentTimeMillis()
        if (mudouHostOuPortas || forcarReconexao) {
            ultimoTriggerBssrMs = agora
            aplicarModoDeOperacao(pularBuscaInicial = true)
        } else if (_statusConexao.value == StatusConexaoEsp32.DESCONECTADO &&
            (agora - ultimoTriggerBssrMs) >= 3500L
        ) {
            // Debounce contra o par de beacons BSSR (broadcast global + subrede)
            ultimoTriggerBssrMs = agora
            aplicarModoDeOperacao(pularBuscaInicial = true)
        }
    }

    private fun aplicarModoDeOperacao(pularBuscaInicial: Boolean = false) {
        tarefaBuscaInicial?.cancel()
        tarefaBuscaInicial = null

        val cfg = _configuracaoEsp32.value
        if (_statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) {
            pararDescobertaContinua()
            _buscandoServidor.value = false
            fecharWebSocketSilencioso()
            mqttClient.stop()
            return
        }
        if (cfg.modoSimuladoAtivo) {
            pararDescobertaContinua()
            _buscandoServidor.value = false
            fecharWebSocketSilencioso()
            mqttClient.stop()
            tarefaReconexao?.cancel()
            _statusConexao.value = StatusConexaoEsp32.CONECTADO
            _leituraRuido.update {
                it.copy(backSense = TelemetriaBackSense(conectadoAoServidor = false, protocoloAtivo = "Simulação"))
            }
            registrarLogPacote("[SIM] Modo de simulação local ativo.")
        } else if (cfg.descobertaAutomaticaAtiva && !pularBuscaInicial) {
            fecharWebSocketSilencioso()
            mqttClient.stop()
            tarefaReconexao?.cancel()
            val descobertaAnterior = tarefaDescoberta
            tarefaDescoberta = null
            _statusConexao.value = StatusConexaoEsp32.CONECTANDO
            _buscandoServidor.value = true
            registrarLogPacote("[AUTO-IP] Procurando servidor BackSense 2.0 na rede (UDP :5008)...")

            lateinit var jobBusca: Job
            jobBusca = escopoCorrotina.launch(Dispatchers.IO) {
                descobertaAnterior?.cancelAndJoin()
                val encontrado = serverDiscovery.buscarUmaVez(timeoutMs = 3000L)
                withContext(Dispatchers.Main.immediate) {
                    if (tarefaBuscaInicial !== jobBusca) return@withContext
                    _buscandoServidor.value = false
                    if (_statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE ||
                        _configuracaoEsp32.value.modoSimuladoAtivo
                    ) {
                        return@withContext
                    }
                    if (encontrado != null) {
                        aplicarServidorDescoberto(encontrado, forcarReconexao = true)
                    } else {
                        registrarLogPacote("[AUTO-IP] Sem beacon imediato; tentando ${_configuracaoEsp32.value.hostLimpo()} e mantendo escuta BSSR em segundo plano.")
                        iniciarDescobertaContinua()
                        conectarCanalAtual()
                    }
                }
            }
            tarefaBuscaInicial = jobBusca
        } else {
            _buscandoServidor.value = false
            // Mantém a escuta BSSR parada durante o handshake inicial; só ativa se houver falhas repetidas
            pararDescobertaContinua()
            conectarCanalAtual()
        }
    }

    private fun conectarBackSenseMqtt() {
        val cfg = _configuracaoEsp32.value
        _statusConexao.value = StatusConexaoEsp32.CONECTANDO
        val clientId = "backsense-android-${UUID.randomUUID().toString().take(6)}"
        registrarLogPacote("[MQTT] Conectando em ${cfg.hostLimpo()}:${cfg.portaMqtt}...")
        mqttClient.start(
            host = cfg.hostLimpo(),
            port = cfg.portaMqtt,
            clientId = clientId,
            topics = listOf(
                "backsense/telemetry",
                "backsense/nodes/+/status",
                "backsense/nodes/+/lwt",
                "backsense/nr15/alerts",
                "backsense/p2p/cmd"
            )
        )
    }

    private fun tratarMensagemMqttRecebida(topic: String, payload: String) {
        if (!_estaMonitorando.value || _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) return
        val cfgAtual = _configuracaoEsp32.value
        when {
            topic == "backsense/telemetry" -> {
                val parsed = parseBackSenseSnapshot(
                    payload,
                    cfgAtual.topicoRuido,
                    cfgAtual.ganhoCalibracaoMicrofoneDb
                ) ?: return
                if (parsed.temNoOnline) {
                    processarNovaAmostraRuido(
                        valorDecibeis = parsed.dbMedido,
                        telemetria = parsed.telemetria,
                        forcarPontoGrafico = false
                    )
                } else {
                    _leituraRuido.update {
                        it.copy(backSense = parsed.telemetria, ultimaAtualizacao = System.currentTimeMillis())
                    }
                }
            }
            topic == "backsense/nr15/alerts" -> {
                val obj = runCatching { JSONObject(payload) }.getOrNull() ?: return
                val level = obj.optString("level", "WARNING")
                val spl = obj.optDouble("spl_db", 0.0).toFloat()
                val msg = obj.optString("message", "Alerta NR-15 via MQTT")
                val node = obj.optString("node_id", "BackSense")
                val sev = if (level == "CRITICAL") SeveridadeRuido.CRITICO else SeveridadeRuido.AVISO
                val alerta = AlertaRuido(
                    identificador = UUID.randomUUID().toString(),
                    decibeisRegistrados = spl,
                    severidade = sev,
                    titulo = "[$node] $level NR-15 (MQTT)",
                    mensagem = msg,
                    carimboTempo = System.currentTimeMillis(),
                    estaReconhecido = false
                )
                _alertas.update { listOf(alerta) + it.take(39) }
                registrarLogPacote("[MQTT-ALERTA] $node: $level (${String.format("%.1f", spl)} dB)")
            }
            topic.endsWith("/status") || topic.endsWith("/lwt") || topic == "backsense/p2p/cmd" -> {
                registrarLogPacote("[MQTT] $topic -> ${payload.take(90)}")
            }
        }
    }

    private fun simularAmostraMicrofone() {
        val ganhoOffset = _configuracaoEsp32.value.ganhoCalibracaoMicrofoneDb
        val chanceDePico = Random.nextInt(100) < 12
        val ruidoBase = 46.0f + (sin(contadorPassos * 0.35) * 8.0f).toFloat()

        val valorBrutoDb = if (chanceDePico) {
            Random.nextFloat() * 22f + 72f
        } else {
            ruidoBase + (Random.nextFloat() * 6f - 3f)
        }

        val valorComGanho = ((valorBrutoDb + ganhoOffset) * 10).toInt() / 10f
        processarNovaAmostraRuido(valorComGanho.coerceIn(25f, 125f))
    }

    fun processarNovaAmostraRuido(
        valorDecibeis: Float,
        telemetria: TelemetriaBackSense? = null,
        forcarPontoGrafico: Boolean = true
    ) {
        val agora = System.currentTimeMillis()
        val leituraAtual = _leituraRuido.value

        val atualizaGrafico = forcarPontoGrafico || (agora - ultimoPontoGraficoMs) >= 240L
        val novoHistorico = if (atualizaGrafico) {
            ultimoPontoGraficoMs = agora
            (leituraAtual.historicoPontos + PontoHistoricoRuido(agora, valorDecibeis)).takeLast(45)
        } else {
            leituraAtual.historicoPontos
        }

        val todosValores = if (novoHistorico.isNotEmpty()) {
            novoHistorico.map { it.decibeis }
        } else {
            listOf(valorDecibeis)
        }

        val semLeituraRealAnterior = leituraAtual.historicoPontos.isEmpty()
        val novoMinimo = if (semLeituraRealAnterior) valorDecibeis else minOf(leituraAtual.decibeisMinimo, valorDecibeis)
        val novoMaximo = if (semLeituraRealAnterior) valorDecibeis else maxOf(leituraAtual.decibeisMaximo, valorDecibeis)
        val novoPico = maxOf(valorDecibeis, if (semLeituraRealAnterior) valorDecibeis else leituraAtual.decibeisPico * 0.985f)
        val leqCalculado = calcularLeq(todosValores)
        val categoriaCalculada = categorizarRuido(valorDecibeis)

        _leituraRuido.value = leituraAtual.copy(
            decibeisAtuais = ((valorDecibeis * 10).toInt() / 10f),
            decibeisPico = (novoPico * 10).toInt() / 10f,
            decibeisMinimo = (novoMinimo * 10).toInt() / 10f,
            decibeisMaximo = (novoMaximo * 10).toInt() / 10f,
            leqEquivalente = leqCalculado,
            categoria = categoriaCalculada,
            historicoPontos = novoHistorico,
            ultimaAtualizacao = agora,
            backSense = telemetria ?: leituraAtual.backSense
        )

        if (forcarPontoGrafico || (agora - ultimoLogMs) >= 1200L) {
            ultimoLogMs = agora
            val tag = if (telemetria != null && telemetria.conectadoAoServidor) {
                val res = if (telemetria.fecRecuperados + telemetria.nackRecuperados > 0) {
                    " | FEC:${telemetria.fecRecuperados} NACK:${telemetria.nackRecuperados}"
                } else ""
                "[BS2 ${telemetria.noEmFoco}/${telemetria.protocoloAtivo}] ${String.format("%.1f", valorDecibeis)} dB(A) | Leq: $leqCalculado | Dose: ${telemetria.dose8hPct.toInt()}%$res"
            } else {
                "[SIM] ${String.format("%.1f", valorDecibeis)} dB(A) | Leq: $leqCalculado dB | ${categoriaCalculada.rotulo}"
            }
            registrarLogPacote(tag)
        }

        verificarLimiaresRuido(valorDecibeis, telemetria?.noEmFoco)
    }

    private fun verificarLimiaresRuido(decibeis: Float, noId: String? = null) {
        val config = _configuracaoLimiar.value
        if (!config.alertasAtivos) return

        val ehCritico = decibeis >= config.limiarCriticoDb
        val ehAviso = decibeis >= config.limiarAvisoDb

        if (ehCritico || ehAviso) {
            val agora = System.currentTimeMillis()
            val possuiAlertaRecente = _alertas.value.any {
                (agora - it.carimboTempo) < 20_000L && !it.estaReconhecido
            }

            if (!possuiAlertaRecente) {
                val severidade = if (ehCritico) SeveridadeRuido.CRITICO else SeveridadeRuido.AVISO
                val prefixoNo = noId?.let { "[$it] " } ?: ""
                val tituloAlerta = if (ehCritico) "Ruído Crítico NR-15!" else "Atenção: Nível de Ação"
                val decFmt = String.format("%.1f", decibeis)
                val mensagemAlerta = if (ehCritico)
                    "${prefixoNo}Pressão sonora em $decFmt dB(A), excedendo o limite de ${config.limiarCriticoDb} dB(A)."
                else
                    "${prefixoNo}Pressão sonora em $decFmt dB(A), acima do limiar de aviso de ${config.limiarAvisoDb} dB(A)."

                val novoAlerta = AlertaRuido(
                    identificador = UUID.randomUUID().toString(),
                    decibeisRegistrados = decibeis,
                    severidade = severidade,
                    titulo = tituloAlerta,
                    mensagem = mensagemAlerta,
                    carimboTempo = agora,
                    estaReconhecido = false
                )

                _alertas.update { listOf(novoAlerta) + it.take(39) }

                if (config.notificacaoHeadsUpAtiva) {
                    assistenteNotificacao.dispararNotificacao(
                        titulo = tituloAlerta,
                        mensagem = mensagemAlerta,
                        ehCritico = ehCritico,
                        vibrar = config.vibracaoAtiva
                    )
                }
            }
        }
    }

    private fun calcularLeq(valoresDecibeis: List<Float>): Float {
        if (valoresDecibeis.isEmpty()) return 0f
        var somaEnergiaLinear = 0.0
        for (v in valoresDecibeis) {
            somaEnergiaLinear += 10.0.pow(v / 10.0)
        }
        val leq = 10.0 * log10(somaEnergiaLinear / valoresDecibeis.size)
        return ((leq * 10).toInt() / 10f).coerceIn(20f, 130f)
    }

    private fun categorizarRuido(decibeis: Float): CategoriaRuido {
        return when {
            decibeis < 40f -> CategoriaRuido.SILENCIOSO
            decibeis < 60f -> CategoriaRuido.CONFORTAVEL
            decibeis < 75f -> CategoriaRuido.MODERADO
            decibeis < 85f -> CategoriaRuido.ELEVADO
            else -> CategoriaRuido.PREJUDICIAL
        }
    }

    fun alternarMonitoramento() {
        _estaMonitorando.value = !_estaMonitorando.value
        registrarLogPacote(if (_estaMonitorando.value) "[APP] Monitoramento retomado." else "[APP] Monitoramento pausado.")
    }

    fun resetarEstatisticas() {
        val valorAtual = _leituraRuido.value.decibeisAtuais
        _leituraRuido.update {
            it.copy(
                decibeisMinimo = valorAtual,
                decibeisMaximo = valorAtual,
                decibeisPico = valorAtual,
                leqEquivalente = valorAtual,
                historicoPontos = listOf(PontoHistoricoRuido(System.currentTimeMillis(), valorAtual))
            )
        }
        registrarLogPacote("[APP] Estatísticas de ruído da sessão resetadas.")
    }

    fun alternarModoOffline() {
        val statusAtual = _statusConexao.value
        if (statusAtual == StatusConexaoEsp32.MODO_OFFLINE) {
            _statusConexao.value = StatusConexaoEsp32.CONECTANDO
            registrarLogPacote("[APP] Modo Online reativado.")
            aplicarModoDeOperacao()
        } else {
            tarefaBuscaInicial?.cancel()
            tarefaBuscaInicial = null
            pararDescobertaContinua()
            _buscandoServidor.value = false
            tarefaReconexao?.cancel()
            fecharWebSocketSilencioso()
            mqttClient.stop()
            _statusConexao.value = StatusConexaoEsp32.MODO_OFFLINE
            registrarLogPacote("[APP] Modo Offline ativo. Mantendo último estado em cache.")
        }
    }

    fun atualizarConfiguracaoLimiar(novaConfiguracao: ConfiguracaoLimiarRuido) {
        _configuracaoLimiar.value = novaConfiguracao
        salvarConfigLimiarPrefs(novaConfiguracao)
        registrarLogPacote("[CONFIG] Limiares NR-15 salvos: Aviso=${novaConfiguracao.limiarAvisoDb.toInt()}dB, Crítico=${novaConfiguracao.limiarCriticoDb.toInt()}dB")
    }

    fun atualizarConfiguracaoEsp32(novaConfiguracao: ConfiguracaoEsp32) {
        val norm = novaConfiguracao.copy(topicoRuido = normalizarAlvoNo(novaConfiguracao.topicoRuido))
        _configuracaoEsp32.value = norm
        salvarConfigEsp32Prefs(norm)
        registrarLogPacote("[CONFIG] Alvo BackSense salvo: ${norm.endpointWsUrl()} (Nó=${norm.topicoRuido})")
        if (_statusConexao.value != StatusConexaoEsp32.MODO_OFFLINE) {
            aplicarModoDeOperacao(pularBuscaInicial = true)
        }
    }

    /**
     * Busca manualmente o beacon UDP `BSSR` (:5008) na rede Wi-Fi local para atualizar o IP do servidor.
     */
    fun procurarServidorAgora() {
        tarefaBuscaInicial?.cancel()
        tarefaBuscaInicial = null
        tarefaReconexao?.cancel()
        val descobertaAnterior = tarefaDescoberta
        tarefaDescoberta = null

        if (_statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) {
            _statusConexao.value = StatusConexaoEsp32.CONECTANDO
        }
        if (_configuracaoEsp32.value.modoSimuladoAtivo) {
            registrarLogPacote("[AUTO-IP] Desative o Modo Simulação para buscar o servidor na rede.")
            return
        }

        _buscandoServidor.value = true
        _statusConexao.value = StatusConexaoEsp32.CONECTANDO
        registrarLogPacote("[AUTO-IP] Buscando servidor BackSense 2.0 na rede local (UDP :5008)...")

        lateinit var jobBusca: Job
        jobBusca = escopoCorrotina.launch(Dispatchers.IO) {
            descobertaAnterior?.cancelAndJoin()
            val encontrado = serverDiscovery.buscarUmaVez(timeoutMs = 4500L)
            withContext(Dispatchers.Main.immediate) {
                if (tarefaBuscaInicial !== jobBusca) return@withContext
                _buscandoServidor.value = false
                if (_statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE ||
                    _configuracaoEsp32.value.modoSimuladoAtivo
                ) {
                    return@withContext
                }
                if (encontrado != null) {
                    aplicarServidorDescoberto(encontrado, forcarReconexao = true)
                } else {
                    registrarLogPacote("[AUTO-IP] Nenhum servidor BackSense encontrado na rede (UDP :5008).")
                    if (_statusConexao.value != StatusConexaoEsp32.CONECTADO) {
                        if (_configuracaoEsp32.value.descobertaAutomaticaAtiva) {
                            iniciarDescobertaContinua()
                        }
                        conectarCanalAtual()
                    }
                }
            }
        }
        tarefaBuscaInicial = jobBusca
    }

    fun encerrar() {
        tarefaBuscaInicial?.cancel()
        tarefaBuscaInicial = null
        pararDescobertaContinua()
        tarefaReconexao?.cancel()
        tarefaTelemetria?.cancel()
        fecharWebSocketSilencioso()
        mqttClient.stop()
    }

    fun selecionarNoMonitorado(noId: String) {
        val norm = normalizarAlvoNo(noId)
        val atual = _configuracaoEsp32.value
        _configuracaoEsp32.value = atual.copy(topicoRuido = norm)
        salvarConfigEsp32Prefs(_configuracaoEsp32.value)
        if (norm != "GLOBAL") {
            val cmd = JSONObject().put("cmd", "select_node").put("node_id", norm).toString()
            webSocketAtivo?.send(cmd)
        }
        registrarLogPacote("[BS2] Foco alterado para: $norm")
    }

    /**
     * Envia comando de controle remoto e/ou sincronismo P2P para um nó específico ou `ALL`.
     */
    fun enviarComandoRemoto(targetNode: String, action: String, value: Int = 0) {
        val alvo = if (targetNode.equals("ALL", ignoreCase = true) ||
            targetNode.equals("GLOBAL", ignoreCase = true)
        ) {
            "ALL"
        } else {
            normalizarAlvoNo(targetNode)
        }

        if (_configuracaoEsp32.value.usarMqttDireto) {
            val topico = when {
                action.startsWith("p2p_", ignoreCase = true) -> "backsense/p2p/cmd"
                alvo == "ALL" -> "backsense/nodes/all/cmd"
                else -> {
                    val key = alvo.lastOrNull { it.isLetterOrDigit() }?.lowercaseChar() ?: 'a'
                    "backsense/nodes/$key/cmd"
                }
            }
            val cmdSeq = (System.currentTimeMillis() and 0x7FFF_FFFFL).toInt()
            val mqttJson = JSONObject()
                .put("target", alvo)
                .put("action", action)
                .put("value", value)
                .put("cmd_seq", cmdSeq)
                .toString()

            escopoCorrotina.launch(Dispatchers.IO) {
                val ok = mqttClient.publish(topico, mqttJson, qos = 1, retain = false)
                registrarLogPacote(
                    if (ok) "[CTRL->MQTT] $topico: $action ($value)"
                    else "[CTRL-ERRO] MQTT desconectado ao publicar em $topico"
                )
            }
            return
        }

        val wsPayload = JSONObject()
            .put("cmd", "remote_control")
            .put("target_node", alvo)
            .put("action", action)
            .put("value", value)
            .toString()

        val wsEnviado = webSocketAtivo?.send(wsPayload) == true
        if (wsEnviado) {
            registrarLogPacote("[CTRL->WS] $alvo: $action ($value)")
            return
        }

        val httpUrl = _configuracaoEsp32.value.endpointRemoteControlUrl()
        val httpJson = JSONObject()
            .put("target_node", alvo)
            .put("action", action)
            .put("value", value)
            .toString()

        escopoCorrotina.launch(Dispatchers.IO) {
            runCatching {
                val body = httpJson.toRequestBody("application/json; charset=utf-8".toMediaType())
                val req = Request.Builder().url(httpUrl).post(body).build()
                clienteHttpCurto.newCall(req).execute().use { resp ->
                    if (resp.isSuccessful) {
                        registrarLogPacote("[CTRL->HTTP] $alvo: $action ($value)")
                    } else {
                        registrarLogPacote("[CTRL-ERRO] HTTP ${resp.code} ao enviar $action para $alvo")
                    }
                }
            }.onFailure { err ->
                registrarLogPacote("[CTRL-ERRO] Falha ao enviar $action: ${err.message}")
            }
        }
    }

    fun reconectarAgora() {
        if (_statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) {
            _statusConexao.value = StatusConexaoEsp32.CONECTANDO
        }
        aplicarModoDeOperacao()
    }

    private fun fecharWebSocketSilencioso() {
        wsSessaoSeq++
        val antigo = webSocketAtivo
        webSocketAtivo = null
        try {
            antigo?.close(1000, "Encerrando")
        } catch (_: Exception) {
        }
    }

    private fun agendarReconexao() {
        val cfg = _configuracaoEsp32.value
        if (cfg.modoSimuladoAtivo || _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) return
        if (tarefaReconexao?.isActive == true) return
        val esperaMs = if (falhasConsecutivasWs <= 1) 1500L else 3000L
        tarefaReconexao = escopoCorrotina.launch(Dispatchers.IO) {
            delay(esperaMs)
            withContext(Dispatchers.Main.immediate) {
                val atual = _configuracaoEsp32.value
                if (!atual.modoSimuladoAtivo &&
                    !atual.usarMqttDireto &&
                    _statusConexao.value == StatusConexaoEsp32.DESCONECTADO
                ) {
                    conectarBackSenseWebSocket()
                }
            }
        }
    }

    private fun conectarBackSenseWebSocket() {
        tarefaReconexao?.cancel()
        fecharWebSocketSilencioso()
        val cfg = _configuracaoEsp32.value
        if (cfg.modoSimuladoAtivo || _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) return

        val url = cfg.endpointWsUrl()
        val sessaoId = ++wsSessaoSeq
        _statusConexao.value = StatusConexaoEsp32.CONECTANDO
        registrarLogPacote("[WS] Conectando ao BackSense 2.0: $url")

        try {
            val requisicao = Request.Builder().url(url).build()
            webSocketAtivo = clienteOkHttp.newWebSocket(requisicao, object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    escopoCorrotina.launch(Dispatchers.Main.immediate) {
                        if (sessaoId != wsSessaoSeq) return@launch
                        falhasConsecutivasWs = 0
                        pararDescobertaContinua()
                        _buscandoServidor.value = false
                        if (_statusConexao.value != StatusConexaoEsp32.MODO_OFFLINE) {
                            _statusConexao.value = StatusConexaoEsp32.CONECTADO
                        }
                        registrarLogPacote("[WS] Conectado ao BackSense 2.0 ($url)")
                        val noFoco = normalizarAlvoNo(_configuracaoEsp32.value.topicoRuido)
                        if (noFoco != "GLOBAL") {
                            val cmd = JSONObject().put("cmd", "select_node").put("node_id", noFoco).toString()
                            webSocket.send(cmd)
                        }
                        buscarAlertasHistoricosServidor()
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    if (sessaoId != wsSessaoSeq || !_estaMonitorando.value || _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) return
                    val cfgAtual = _configuracaoEsp32.value
                    val parsed = parseBackSenseSnapshot(
                        text,
                        cfgAtual.topicoRuido,
                        cfgAtual.ganhoCalibracaoMicrofoneDb
                    ) ?: return

                    if (parsed.temNoOnline) {
                        processarNovaAmostraRuido(
                            valorDecibeis = parsed.dbMedido,
                            telemetria = parsed.telemetria,
                            forcarPontoGrafico = false
                        )
                    } else {
                        _leituraRuido.update {
                            it.copy(backSense = parsed.telemetria, ultimaAtualizacao = System.currentTimeMillis())
                        }
                    }
                }

                override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                    escopoCorrotina.launch(Dispatchers.Main.immediate) {
                        if (sessaoId != wsSessaoSeq) return@launch
                        if (_statusConexao.value != StatusConexaoEsp32.MODO_OFFLINE && !_configuracaoEsp32.value.modoSimuladoAtivo) {
                            falhasConsecutivasWs++
                            _statusConexao.value = StatusConexaoEsp32.DESCONECTADO
                            if (falhasConsecutivasWs >= 2) {
                                iniciarDescobertaContinua()
                            }
                            agendarReconexao()
                        }
                    }
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    escopoCorrotina.launch(Dispatchers.Main.immediate) {
                        if (sessaoId != wsSessaoSeq) return@launch
                        if (_statusConexao.value != StatusConexaoEsp32.MODO_OFFLINE && !_configuracaoEsp32.value.modoSimuladoAtivo) {
                            falhasConsecutivasWs++
                            _statusConexao.value = StatusConexaoEsp32.DESCONECTADO
                            val detalhe = t.message?.take(48) ?: t.javaClass.simpleName
                            registrarLogPacote("[WS] Sem resposta de ${cfg.hostLimpo()}:${cfg.portaBroker} ($detalhe). Reconectando...")
                            if (falhasConsecutivasWs >= 2) {
                                iniciarDescobertaContinua()
                            }
                            agendarReconexao()
                        }
                    }
                }
            })
        } catch (e: Exception) {
            falhasConsecutivasWs++
            _statusConexao.value = StatusConexaoEsp32.DESCONECTADO
            registrarLogPacote("[WS] Erro ao abrir WebSocket: ${e.message}")
            if (falhasConsecutivasWs >= 2) {
                iniciarDescobertaContinua()
            }
            agendarReconexao()
        }
    }

    private fun buscarAlertasHistoricosServidor() {
        val url = _configuracaoEsp32.value.endpointReportsUrl("daily")
        escopoCorrotina.launch(Dispatchers.IO) {
            runCatching {
                val req = Request.Builder().url(url).build()
                clienteHttpCurto.newCall(req).execute().use { resp ->
                    if (resp.isSuccessful) {
                        val body = resp.body?.string() ?: return@use
                        val importados = parseBackSenseReportsAlerts(body)
                        if (importados.isNotEmpty()) {
                            _alertas.update { atuais ->
                                val idsExistentes = atuais.map { it.identificador }.toHashSet()
                                val novos = importados.filter { !idsExistentes.contains(it.identificador) }
                                (atuais + novos).take(40)
                            }
                        }
                    }
                }
            }
        }
    }

    fun reconhecerAlerta(idAlerta: String) {
        _alertas.update { lista ->
            lista.map { if (it.identificador == idAlerta) it.copy(estaReconhecido = true) else it }
        }
    }

    fun limparTodosAlertas() {
        _alertas.value = emptyList()
    }

    fun dispararAlertaTesteRuido() {
        assistenteNotificacao.dispararNotificacao(
            titulo = "Teste: Pico de Ruído Crítico!",
            mensagem = "Alerta de teste acústico: 89.2 dB(A) (NR-15 BackSense 2.0).",
            ehCritico = true,
            vibrar = true
        )
        val alerta = AlertaRuido(
            identificador = UUID.randomUUID().toString(),
            decibeisRegistrados = 89.2f,
            severidade = SeveridadeRuido.CRITICO,
            titulo = "Teste Manual de Ruído",
            mensagem = "Disparo de alerta de teste acústico executado pelo usuário.",
            carimboTempo = System.currentTimeMillis(),
            estaReconhecido = true
        )
        _alertas.update { listOf(alerta) + it }
    }

    private fun registrarLogPacote(mensagem: String) {
        _registrosPacotes.update { (listOf(mensagem) + it).take(50) }
    }

    fun limparLogs() {
        _registrosPacotes.value = emptyList()
    }
}
