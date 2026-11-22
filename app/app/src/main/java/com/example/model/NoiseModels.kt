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
 * Estado atual das leituras de ruído coletadas do microfone do ESP-32.
 */
data class LeituraRuido(
    val decibeisAtuais: Float = 42.0f,
    val decibeisPico: Float = 45.0f,
    val decibeisMinimo: Float = 38.0f,
    val decibeisMaximo: Float = 58.0f,
    val leqEquivalente: Float = 46.5f, // Nível contínuo equivalente de ruído
    val categoria: CategoriaRuido = CategoriaRuido.CONFORTAVEL,
    val historicoPontos: List<PontoHistoricoRuido> = emptyList(),
    val ultimaAtualizacao: Long = System.currentTimeMillis()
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
    val limiarAvisoDb: Float = 75.0f,
    val limiarCriticoDb: Float = 85.0f,
    val alertasAtivos: Boolean = true,
    val vibracaoAtiva: Boolean = true,
    val notificacaoHeadsUpAtiva: Boolean = true
)

/**
 * Estado da conexão com o módulo microfone ESP-32.
 */
enum class StatusConexaoEsp32 {
    CONECTADO,
    CONECTANDO,
    MODO_OFFLINE,
    DESCONECTADO
}

/**
 * Parâmetros de rede, tópicos e calibração de sensibilidade do ESP-32.
 */
data class ConfiguracaoEsp32(
    val nomeDispositivo: String = "ESP32_Mic_Ruido_01",
    val servidorBroker: String = "broker.emqx.io",
    val portaBroker: Int = 8083,
    val topicoRuido: String = "esp32/noise/data",
    val topicoAlerta: String = "esp32/noise/alert",
    val ganhoCalibracaoMicrofoneDb: Float = 0.0f, // Offset de calibração em dB
    val utilizaWebSocket: Boolean = true,
    val modoSimuladoAtivo: Boolean = true // Simulação ativa enquanto o circuito físico não é conectado
)
