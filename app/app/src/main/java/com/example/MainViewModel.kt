package com.example

import android.app.Application
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.example.data.NoiseRepository
import com.example.data.NotificationHelper
import com.example.model.AlertaRuido
import com.example.model.ConfiguracaoEsp32
import com.example.model.ConfiguracaoLimiarRuido
import com.example.model.LeituraRuido
import com.example.model.StatusConexaoEsp32
import com.example.ui.navigation.AppDestination
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow

/**
 * ViewModel principal responsável por manter o estado da interface,
 * conectar as ações do usuário ao repositório de áudio e expor fluxos de dados reativos.
 */
class MainViewModel(aplicacao: Application) : AndroidViewModel(aplicacao) {

    // Auxiliares de notificações nativas e repositório acústico
    private val assistenteNotificacao = NotificationHelper(aplicacao)
    private val repositorioRuido = NoiseRepository(aplicacao, assistenteNotificacao, viewModelScope)

    // Destino atual na barra de navegação
    private val _destinoAtual = MutableStateFlow(AppDestination.DASHBOARD)
    val destinoAtual: StateFlow<AppDestination> = _destinoAtual.asStateFlow()

    // Fluxos reativos de telemetria de ruído e status do ESP-32
    val leituraRuido: StateFlow<LeituraRuido> = repositorioRuido.leituraRuido
    val configuracaoEsp32: StateFlow<ConfiguracaoEsp32> = repositorioRuido.configuracaoEsp32
    val statusConexao: StateFlow<StatusConexaoEsp32> = repositorioRuido.statusConexao
    val configuracaoLimiar: StateFlow<ConfiguracaoLimiarRuido> = repositorioRuido.configuracaoLimiar
    val alertas: StateFlow<List<AlertaRuido>> = repositorioRuido.alertas
    val estaMonitorando: StateFlow<Boolean> = repositorioRuido.estaMonitorando
    val registrosPacotes: StateFlow<List<String>> = repositorioRuido.registrosPacotes
    val buscandoServidor: StateFlow<Boolean> = repositorioRuido.buscandoServidor

    /**
     * Altera o destino de navegação ativo.
     */
    fun navegarPara(destino: AppDestination) {
        _destinoAtual.value = destino
    }

    /**
     * Pausa ou retoma o monitoramento contínuo do microfone.
     */
    fun alternarMonitoramento() {
        repositorioRuido.alternarMonitoramento()
    }

    /**
     * Zera as estatísticas de ruído da sessão (mínimo, máximo, pico e Leq).
     */
    fun resetarEstatisticas() {
        repositorioRuido.resetarEstatisticas()
    }

    /**
     * Alterna entre o modo online e o modo offline.
     */
    fun alternarModoOffline() {
        repositorioRuido.alternarModoOffline()
    }

    /**
     * Injeciona manualmente uma leitura de decibéis para testes.
     */
    fun injetarDecibeisTeste(decibeis: Float) {
        repositorioRuido.processarNovaAmostraRuido(decibeis)
    }

    /**
     * Salva novos parâmetros de conexão e sensibilidade do ESP-32.
     */
    fun salvarConfiguracaoEsp32(configuracao: ConfiguracaoEsp32) {
        repositorioRuido.atualizarConfiguracaoEsp32(configuracao)
    }

    /**
     * Salva novos limiares de aviso e ruído crítico.
     */
    fun salvarConfiguracaoLimiar(configuracao: ConfiguracaoLimiarRuido) {
        repositorioRuido.atualizarConfiguracaoLimiar(configuracao)
    }

    /**
     * Reconhece uma ocorrência de alerta de ruído.
     */
    fun reconhecerAlerta(idAlerta: String) {
        repositorioRuido.reconhecerAlerta(idAlerta)
    }

    /**
     * Limpa o histórico de alertas.
     */
    fun limparTodosAlertas() {
        repositorioRuido.limparTodosAlertas()
    }

    /**
     * Dispara um teste prático de notificação de pico de ruído.
     */
    fun dispararAlertaTeste() {
        repositorioRuido.dispararAlertaTesteRuido()
    }

    /**
     * Limpa a caixa de logs de pacotes.
     */
    fun limparLogs() {
        repositorioRuido.limparLogs()
    }

    /**
     * Seleciona o nó ESP32 exibido no decibelímetro ("GLOBAL" ou "Nó A", "Nó B", ...).
     */
    fun selecionarNoBackSense(noId: String) {
        repositorioRuido.selecionarNoMonitorado(noId)
    }

    /**
     * Força tentativa imediata de reconexão ao servidor BackSense 2.0.
     */
    fun reconectarServidor() {
        repositorioRuido.reconectarAgora()
    }

    /**
     * Procura automaticamente o servidor BackSense 2.0 na rede Wi-Fi via beacon UDP BSSR (:5008).
     */
    fun procurarServidorNaRede() {
        repositorioRuido.procurarServidorAgora()
    }

    override fun onCleared() {
        super.onCleared()
        repositorioRuido.encerrar()
    }

    /**
     * Dispara comando de controle remoto / P2P para os dispositivos ESP32-S3 via BackSense 2.0.
     */
    fun enviarComandoRemotoEsp(targetNode: String, action: String, value: Int = 0) {
        repositorioRuido.enviarComandoRemoto(targetNode, action, value)
    }
}
