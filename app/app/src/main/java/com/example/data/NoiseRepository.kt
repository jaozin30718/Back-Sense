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
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import okhttp3.OkHttpClient
import okhttp3.Request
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
 * Repositório central que gerencia os dados de áudio coletados pelo microfone do ESP-32,
 * realiza cálculos acústicos como Leq (nível equivalente contínuo), monitora limiares de segurança
 * e orquestra a comunicação online e modo offline.
 */
class NoiseRepository(
    private val contexto: Context,
    private val assistenteNotificacao: NotificationHelper,
    private val escopoCorrotina: CoroutineScope
) {
    // Cliente HTTP e WebSocket para comunicação com o Broker MQTT
    private val clienteOkHttp = OkHttpClient.Builder()
        .readTimeout(10, TimeUnit.SECONDS)
        .connectTimeout(10, TimeUnit.SECONDS)
        .build()

    private var webSocketAtivo: WebSocket? = null
    private var tarefaTelemetria: Job? = null
    private var contadorPassos = 0L

    // Estado da conexão com o ESP-32
    private val _statusConexao = MutableStateFlow(StatusConexaoEsp32.CONECTADO)
    val statusConexao: StateFlow<StatusConexaoEsp32> = _statusConexao.asStateFlow()

    // Configuração de rede e dispositivo ESP-32
    private val _configuracaoEsp32 = MutableStateFlow(ConfiguracaoEsp32())
    val configuracaoEsp32: StateFlow<ConfiguracaoEsp32> = _configuracaoEsp32.asStateFlow()

    // Configurações de limiares acústicos de alerta
    private val _configuracaoLimiar = MutableStateFlow(ConfiguracaoLimiarRuido())
    val configuracaoLimiar: StateFlow<ConfiguracaoLimiarRuido> = _configuracaoLimiar.asStateFlow()

    // Leitura atual do microfone com histórico e estatísticas
    private val _leituraRuido = MutableStateFlow(LeituraRuido())
    val leituraRuido: StateFlow<LeituraRuido> = _leituraRuido.asStateFlow()

    // Lista de alertas de ruídos excessivos disparados
    private val _alertas = MutableStateFlow<List<AlertaRuido>>(emptyList())
    val alertas: StateFlow<List<AlertaRuido>> = _alertas.asStateFlow()

    // Controle de pausa e retomada da escuta
    private val _estaMonitorando = MutableStateFlow(true)
    val estaMonitorando: StateFlow<Boolean> = _estaMonitorando.asStateFlow()

    // Histórico de mensagens e pacotes recebidos
    private val _registrosPacotes = MutableStateFlow<List<String>>(emptyList())
    val registrosPacotes: StateFlow<List<String>> = _registrosPacotes.asStateFlow()

    init {
        iniciarHistoricoInicial()
        iniciarLoopTelemetria()
    }

    /**
     * Inicializa a série histórica com amostras acústicas de base para visualização imediata nos gráficos.
     */
    private fun iniciarHistoricoInicial() {
        val agora = System.currentTimeMillis()
        val pontosIniciais = mutableListOf<PontoHistoricoRuido>()
        val nivelBaseDb = 48f

        for (i in 30 downTo 0) {
            val momento = agora - (i * 1000L)
            val variacaoRuido = ((sin(i * 0.3) * 6f) + (Random.nextFloat() * 4f - 2f)).toFloat()
            val decibeisCalculados = (nivelBaseDb + variacaoRuido).coerceIn(30f, 110f)
            pontosIniciais.add(PontoHistoricoRuido(momento, decibeisCalculados))
        }

        val listaValores = pontosIniciais.map { it.decibeis }
        val menorDb = listaValores.minOrNull() ?: 38f
        val maiorDb = listaValores.maxOrNull() ?: 60f
        val leqMedio = calcularLeq(listaValores)

        _leituraRuido.value = LeituraRuido(
            decibeisAtuais = listaValores.last(),
            decibeisPico = maiorDb,
            decibeisMinimo = menorDb,
            decibeisMaximo = maiorDb,
            leqEquivalente = leqMedio,
            categoria = categorizarRuido(listaValores.last()),
            historicoPontos = pontosIniciais,
            ultimaAtualizacao = agora
        )
    }

    /**
     * Inicia a rotina em segundo plano que recebe ou simula as leituras do microfone.
     */
    private fun iniciarLoopTelemetria() {
        tarefaTelemetria?.cancel()
        tarefaTelemetria = escopoCorrotina.launch(Dispatchers.Default) {
            while (isActive) {
                delay(1200) // Taxa de amostragem padrão de 1,2 segundos
                contadorPassos++

                if (!_estaMonitorando.value || _statusConexao.value == StatusConexaoEsp32.MODO_OFFLINE) {
                    continue
                }

                // Enquanto o circuito físico não estiver plugado, executa simulação realista de ruído
                if (_configuracaoEsp32.value.modoSimuladoAtivo) {
                    simularAmostraMicrofone()
                }
            }
        }
    }

    /**
     * Simula ruídos ambientes normais com picos esporádicos (conversação, fechamento de portas, máquinas).
     */
    private fun simularAmostraMicrofone() {
        val ganhoOffset = _configuracaoEsp32.value.ganhoCalibracaoMicrofoneDb
        val chanceDePico = Random.nextInt(100) < 12 // 12% de probabilidade de pico súbito de ruído
        val ruídoBase = 46.0f + (sin(contadorPassos * 0.35) * 8.0f).toFloat()

        val valorBrutoDb = if (chanceDePico) {
            Random.nextFloat() * 22f + 72f // Pico de 72 a 94 dB
        } else {
            ruídoBase + (Random.nextFloat() * 6f - 3f)
        }

        val valorComGanho = ((valorBrutoDb + ganhoOffset) * 10).toInt() / 10f
        val valorFinalClamped = valorComGanho.coerceIn(25f, 125f)

        processarNovaAmostraRuido(valorFinalClamped)
    }

    /**
     * Processa uma nova amostra em decibéis vinda do microfone físico do ESP-32 ou do simulador.
     */
    fun processarNovaAmostraRuido(valorDecibeis: Float) {
        val agora = System.currentTimeMillis()
        val leituraAtual = _leituraRuido.value

        // Adiciona ao histórico mantendo as últimas 45 amostras na janela temporal
        val novoHistorico = (leituraAtual.historicoPontos + PontoHistoricoRuido(agora, valorDecibeis)).takeLast(45)
        val todosValores = novoHistorico.map { it.decibeis }

        val novoMinimo = minOf(leituraAtual.decibeisMinimo, valorDecibeis)
        val novoMaximo = maxOf(leituraAtual.decibeisMaximo, valorDecibeis)
        val novoPico = maxOf(valorDecibeis, leituraAtual.decibeisPico * 0.98f) // Decaimento suave de pico
        val leqCalculado = calcularLeq(todosValores)
        val categoriaCalculada = categorizarRuido(valorDecibeis)

        _leituraRuido.value = leituraAtual.copy(
            decibeisAtuais = valorDecibeis,
            decibeisPico = (novoPico * 10).toInt() / 10f,
            decibeisMinimo = (novoMinimo * 10).toInt() / 10f,
            decibeisMaximo = (novoMaximo * 10).toInt() / 10f,
            leqEquivalente = leqCalculado,
            categoria = categoriaCalculada,
            historicoPontos = novoHistorico,
            ultimaAtualizacao = agora
        )

        registrarLogPacote("[MIC-ESP32] Nível: $valorDecibeis dB(A) | Leq: $leqCalculado dB | Categoria: ${categoriaCalculada.rotulo}")

        // Avalia se o ruído ultrapassou os limites configurados
        verificarLimiaresRuido(valorDecibeis)
    }

    /**
     * Verifica os limiares de segurança (Aviso e Crítico) e emite alerta caso excedidos.
     */
    private fun verificarLimiaresRuido(decibeis: Float) {
        val config = _configuracaoLimiar.value
        if (!config.alertasAtivos) return

        val ehCritico = decibeis >= config.limiarCriticoDb
        val ehAviso = decibeis >= config.limiarAvisoDb

        if (ehCritico || ehAviso) {
            val agora = System.currentTimeMillis()
            // Evita disparar alertas duplicados num intervalo menor que 20 segundos
            val possuiAlertaRecente = _alertas.value.any {
                (agora - it.carimboTempo) < 20_000L && !it.estaReconhecido
            }

            if (!possuiAlertaRecente) {
                val severidade = if (ehCritico) SeveridadeRuido.CRITICO else SeveridadeRuido.AVISO
                val tituloAlerta = if (ehCritico) "Ruído Crítico Detectado!" else "Ruído Elevado (Atenção)"
                val mensagemAlerta = if (ehCritico)
                    "Microfone do ESP-32 detectou $decibeis dB(A), ultrapassando o limiar seguro de ${config.limiarCriticoDb} dB."
                else
                    "Pressão sonora em $decibeis dB(A), acima do limiar de aviso de ${config.limiarAvisoDb} dB."

                val novoAlerta = AlertaRuido(
                    identificador = UUID.randomUUID().toString(),
                    decibeisRegistrados = decibeis,
                    severidade = severidade,
                    titulo = tituloAlerta,
                    mensagem = mensagemAlerta,
                    carimboTempo = agora,
                    estaReconhecido = false
                )

                _alertas.update { listOf(novoAlerta) + it.take(30) }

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

    /**
     * Calcula o Nível Sonoro Contínuo Equivalente (Leq) usando a média logarítmica de energia acústica:
     * Leq = 10 * log10( (1/N) * sum( 10^(dB/10) ) )
     */
    private fun calcularLeq(valoresDecibeis: List<Float>): Float {
        if (valoresDecibeis.isEmpty()) return 0f
        var somaEnergiaLinear = 0.0
        for (v in valoresDecibeis) {
            somaEnergiaLinear += 10.0.pow(v / 10.0)
        }
        val leq = 10.0 * log10(somaEnergiaLinear / valoresDecibeis.size)
        return ((leq * 10).toInt() / 10f).coerceIn(20f, 130f)
    }

    /**
     * Classifica o nível sonoro medido em faixas de conforto acústico e segurança.
     */
    private fun categorizarRuido(decibeis: Float): CategoriaRuido {
        return when {
            decibeis < 40f -> CategoriaRuido.SILENCIOSO
            decibeis < 60f -> CategoriaRuido.CONFORTAVEL
            decibeis < 75f -> CategoriaRuido.MODERADO
            decibeis < 85f -> CategoriaRuido.ELEVADO
            else -> CategoriaRuido.PREJUDICIAL
        }
    }

    /**
     * Alterna o estado de monitoramento (pausa ou retoma a coleta do microfone).
     */
    fun alternarMonitoramento() {
        _estaMonitorando.value = !_estaMonitorando.value
        registrarLogPacote(if (_estaMonitorando.value) "[APP] Monitoramento retomado." else "[APP] Monitoramento pausado.")
    }

    /**
     * Zera as métricas estatísticas acumuladas da sessão (mínimo, máximo, pico e Leq).
     */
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

    /**
     * Alterna entre o modo online e o modo offline (cache local dos dados).
     */
    fun alternarModoOffline() {
        val statusAtual = _statusConexao.value
        if (statusAtual == StatusConexaoEsp32.MODO_OFFLINE) {
            _statusConexao.value = StatusConexaoEsp32.CONECTADO
            registrarLogPacote("[ESP32] Modo Online ativado. Conectado ao fluxo do microfone.")
        } else {
            _statusConexao.value = StatusConexaoEsp32.MODO_OFFLINE
            registrarLogPacote("[ESP32] Modo Offline ativado. Exibindo dados locais em cache.")
        }
    }

    /**
     * Atualiza as configurações de limiares de alerta de ruído.
     */
    fun atualizarConfiguracaoLimiar(novaConfiguracao: ConfiguracaoLimiarRuido) {
        _configuracaoLimiar.value = novaConfiguracao
        registrarLogPacote("[CONFIG] Limiares acústicos atualizados: Aviso=${novaConfiguracao.limiarAvisoDb}dB, Crítico=${novaConfiguracao.limiarCriticoDb}dB")
    }

    /**
     * Atualiza as configurações de conexão e microfone do ESP-32.
     */
    fun atualizarConfiguracaoEsp32(novaConfiguracao: ConfiguracaoEsp32) {
        _configuracaoEsp32.value = novaConfiguracao
        registrarLogPacote("[CONFIG] Parâmetros ESP-32 atualizados (Tópico: ${novaConfiguracao.topicoRuido}, Ganho: ${novaConfiguracao.ganhoCalibracaoMicrofoneDb}dB)")
        conectarWebSocketSeHabilitado()
    }

    /**
     * Tenta conexão direta via WebSocket com o broker MQTT do ESP-32.
     */
    private fun conectarWebSocketSeHabilitado() {
        try {
            webSocketAtivo?.close(1000, "Reconectando")
            val config = _configuracaoEsp32.value
            val url = "ws://${config.servidorBroker}:${config.portaBroker}/mqtt"

            val requisicao = Request.Builder().url(url).build()
            webSocketAtivo = clienteOkHttp.newWebSocket(requisicao, object : WebSocketListener() {
                override fun onOpen(webSocket: WebSocket, response: Response) {
                    registrarLogPacote("[ESP32-MQTT] Conectado ao Broker para escuta do microfone: $url")
                    if (_statusConexao.value != StatusConexaoEsp32.MODO_OFFLINE) {
                        _statusConexao.value = StatusConexaoEsp32.CONECTADO
                    }
                }

                override fun onMessage(webSocket: WebSocket, text: String) {
                    processarPacoteRecebidoEsp32(text)
                }

                override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                    registrarLogPacote("[ESP32-MQTT] Aguardando módulo físico do ESP-32. Simulação ativa.")
                }
            })
        } catch (e: Exception) {
            registrarLogPacote("[ESP32] Comunicação local em execução: ${e.message}")
        }
    }

    /**
     * Interpreta as mensagens JSON ou strings em decibéis enviadas pelo microfone do ESP-32.
     */
    private fun processarPacoteRecebidoEsp32(dadosBrutos: String) {
        try {
            registrarLogPacote("[ESP32 RX] $dadosBrutos")
            val json = JSONObject(dadosBrutos)
            if (json.has("db")) {
                val db = json.getDouble("db").toFloat()
                processarNovaAmostraRuido(db)
            }
        } catch (_: Exception) {
            val valorFloat = dadosBrutos.trim().toFloatOrNull()
            if (valorFloat != null) {
                processarNovaAmostraRuido(valorFloat)
            }
        }
    }

    /**
     * Aplica um ajuste fino de ganho em decibéis para calibração do microfone.
     */
    fun enviarComandoCalibracao(offsetDb: Float) {
        _configuracaoEsp32.update { it.copy(ganhoCalibracaoMicrofoneDb = offsetDb) }
        registrarLogPacote("[ESP32 TX] Calibração de sensibilidade aplicada: ${offsetDb} dB")
    }

    /**
     * Marca um alerta como reconhecido pelo operador.
     */
    fun reconhecerAlerta(idAlerta: String) {
        _alertas.update { lista ->
            lista.map { if (it.identificador == idAlerta) it.copy(estaReconhecido = true) else it }
        }
    }

    /**
     * Limpa o histórico de alertas.
     */
    fun limparTodosAlertas() {
        _alertas.value = emptyList()
    }

    /**
     * Dispara um alerta de teste sonoro de 89.2 dB para validação do usuário.
     */
    fun dispararAlertaTesteRuido() {
        assistenteNotificacao.dispararNotificacao(
            titulo = "Teste: Pico de Ruído Crítico!",
            mensagem = "Alerta de teste acústico: 89.2 dB(A) detectado pelo microfone do ESP-32.",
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

    /**
     * Registra uma linha no histórico de pacotes.
     */
    private fun registrarLogPacote(mensagem: String) {
        _registrosPacotes.update { (listOf(mensagem) + it).take(50) }
    }

    /**
     * Limpa a caixa de logs de pacotes.
     */
    fun limparLogs() {
        _registrosPacotes.value = emptyList()
    }
}
