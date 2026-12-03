package com.example.model

/**
 * Categorias de intensidade de ruído de acordo com normas técnicas de conforto e saúde auditiva.
 */
enum class CategoriaRuido(
    val rotulo: String,
    val descricao: String,
    val decibeisMinimos: Float,
    val decibeisMaximos: Float
) {
    SILENCIOSO("Silencioso", "Ambiente calmo / biblioteca", 0f, 40f),
    CONFORTAVEL("Confortável", "Conversa tranquila / escritório", 40f, 60f),
    MODERADO("Moderado", "Trânsito moderado / sala de aula", 60f, 75f),
    ELEVADO("Elevado (Atenção)", "Aviso de desconforto acústico", 75f, 85f),
    PREJUDICIAL("Prejudicial / Crítico", "Risco de dano auditivo (Norma NR-15)", 85f, 130f)
}

/**
 * Ponto de amostragem acústica no tempo para geração de gráficos.
 */
data class PontoHistoricoRuido(
    val carimboTempo: Long,
    val decibeis: Float
)

/**
 * Estado resumido de um nó ESP32 conectado ao servidor BackSense 2.0.
 */
data class NoBackSenseInfo(
    val nodeId: String,
    val online: Boolean,
    val protocol: String,
    val splDb: Float,
    val splPeakDb: Float,
    val worldAngleDeg: Float,
    val confidence: Float,
    val pps: Float,
    val lossPct: Float,
    val active: Boolean,
    val paused: Boolean = false,
    val codecMode: String = "DET5",
    val gainDb: Int = 9,
    val rssiDbm: Int = 0,
    val peersCount: Int = 0,
    val ledBlinking: Boolean = false,
    val mqttConnected: Boolean = false
)

/**
 * Posição 2D estimada por triangulação multi-nó no galpão.
 */
data class FonteTrianguladaInfo(
    val x: Float,
    val y: Float,
    val label: String,
    val confidence: Float
)

/**
 * Dados espaciais, NR-15 e resiliência de rede vindos do TelemetrySnapshot do BackSense 2.0.
 */
data class TelemetriaBackSense(
    val conectadoAoServidor: Boolean = false,
    val noEmFoco: String = "GLOBAL",
    val nivelNr15: String = "NORMAL",
    val dose8hPct: Float = 0f,
    val tempoMaxExposicaoMin: Float? = null,
    val nosOnline: Int = 0,
    val totalNos: Int = 0,
    val protocoloAtivo: String = "—",
    val pps: Float = 0f,
    val lossPct: Float = 0f,
    val fecRecuperados: Long = 0L,
    val nackRecuperados: Long = 0L,
    val jitterMs: Float = 0f,
    val nos: List<NoBackSenseInfo> = emptyList(),
    val fontesTrianguladas: List<FonteTrianguladaInfo> = emptyList(),
    val mqttBrokerAtivo: Boolean = false,
    val mqttClientes: Int = 0,
    val mqttMensagens: Long = 0L,
    val mqttPorta: Int = 1883,
    val mqttExternoConectado: Boolean = false
)

/**
 * Estado atual das leituras de ruído coletadas do BackSense 2.0 / ESP32 ou do simulador.
 */
data class LeituraRuido(
    val decibeisAtuais: Float = 42.0f,
    val decibeisPico: Float = 45.0f,
    val decibeisMinimo: Float = 38.0f,
    val decibeisMaximo: Float = 58.0f,
    val leqEquivalente: Float = 46.5f, // Nível contínuo equivalente de ruído
    val categoria: CategoriaRuido = CategoriaRuido.CONFORTAVEL,
    val historicoPontos: List<PontoHistoricoRuido> = emptyList(),
    val ultimaAtualizacao: Long = System.currentTimeMillis(),
    val backSense: TelemetriaBackSense = TelemetriaBackSense()
)

/**
 * Severidade do alerta sonoro.
 */
enum class SeveridadeRuido {
    INFORMATIVO,
    AVISO,
    CRITICO
}

/**
 * Registro de ocorrência de excesso sonoro ou pico de ruído.
 */
data class AlertaRuido(
    val identificador: String,
    val decibeisRegistrados: Float,
    val severidade: SeveridadeRuido,
    val titulo: String,
    val mensagem: String,
    val carimboTempo: Long = System.currentTimeMillis(),
    val estaReconhecido: Boolean = false
)

/**
 * Configuração dos limiares de segurança e notificações acústicas.
 */
data class ConfiguracaoLimiarRuido(
    val limiarAvisoDb: Float = 82.0f,
    val limiarCriticoDb: Float = 85.0f,
    val alertasAtivos: Boolean = true,
    val vibracaoAtiva: Boolean = true,
    val notificacaoHeadsUpAtiva: Boolean = true
)

/**
 * Estado da conexão com o servidor BackSense 2.0 / ESP-32.
 */
enum class StatusConexaoEsp32 {
    CONECTADO,
    CONECTANDO,
    MODO_OFFLINE,
    DESCONECTADO
}

/**
 * Parâmetros de conexão ao servidor BackSense 2.0, nó monitorado e offset local.
 */
data class ConfiguracaoEsp32(
    val nomeDispositivo: String = "BackSense 2.0",
    val servidorBroker: String = "192.168.0.234",
    val portaBroker: Int = 8080,
    val portaMqtt: Int = 1883,
    val topicoRuido: String = "GLOBAL", // "GLOBAL" (máximo NR-15) ou "Nó A", "Nó B", ...
    val topicoAlerta: String = "nr15",
    val ganhoCalibracaoMicrofoneDb: Float = 0.0f, // Offset de calibração em dB
    val utilizaWebSocket: Boolean = true,
    val usarMqttDireto: Boolean = false,
    val modoSimuladoAtivo: Boolean = false,
    val descobertaAutomaticaAtiva: Boolean = true
) {
    fun hostLimpo(): String = servidorBroker
        .trim()
        .removePrefix("http://")
        .removePrefix("https://")
        .removePrefix("ws://")
        .removePrefix("wss://")
        .substringBefore("/")
        .ifEmpty { "192.168.0.234" }

    fun endpointWsUrl(): String = "ws://${hostLimpo()}:$portaBroker/ws/telemetry"

    fun endpointReportsUrl(period: String = "daily"): String =
        "http://${hostLimpo()}:$portaBroker/api/reports?period=$period"

    fun endpointRemoteControlUrl(): String =
        "http://${hostLimpo()}:$portaBroker/api/remote"
}
