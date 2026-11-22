package com.example.data

import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat
import com.example.MainActivity
import java.util.concurrent.atomic.AtomicInteger

/**
 * Utilitário responsável pelo disparo de notificações do sistema e controle de vibração tátil.
 */
class NotificationHelper(private val contexto: Context) {

    // Serviço nativo do Android para envio de notificações
    private val gerenciadorNotificacoes =
        contexto.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager

    // Gerador de identificadores únicos para cada notificação disparada
    private val geradorIdNotificacao = AtomicInteger(100)

    companion object {
        const val CANAL_ALERTAS_CRITICOS = "ruido_alertas_criticos"
        const val CANAL_STATUS_GERAL = "ruido_status_geral"
    }

    init {
        criarCanaisNotificacao()
    }

    /**
     * Cria os canais de notificação exigidos a partir do Android 8.0 (API 26).
     */
    private fun criarCanaisNotificacao() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            // Canal para picos sonoros críticos (excede 85 dB) com prioridade máxima
            val canalCritico = NotificationChannel(
                CANAL_ALERTAS_CRITICOS,
                "Alertas Críticos de Ruído",
                NotificationManager.IMPORTANCE_HIGH
            ).apply {
                description = "Notificações urgentes quando o microfone registrar ruído acima do limiar seguro"
                enableVibration(true)
                vibrationPattern = longArrayOf(0, 300, 200, 300)
            }

            // Canal para avisos gerais de conexão do ESP-32
            val canalGeral = NotificationChannel(
                CANAL_STATUS_GERAL,
                "Status do ESP-32 e Ruído",
                NotificationManager.IMPORTANCE_DEFAULT
            ).apply {
                description = "Atualizações gerais de conexão e telemetria acústica"
            }

            gerenciadorNotificacoes.createNotificationChannel(canalCritico)
            gerenciadorNotificacoes.createNotificationChannel(canalGeral)
        }
    }

    /**
     * Verifica se o aplicativo possui permissão para emitir notificações no Android 13+ (POST_NOTIFICATIONS).
     */
    fun podeEnviarNotificacoes(): Boolean {
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            ContextCompat.checkSelfPermission(
                contexto,
                android.Manifest.permission.POST_NOTIFICATIONS
            ) == PackageManager.PERMISSION_GRANTED
        } else {
            true
        }
    }

    /**
     * Dispara uma notificação nativa heads-up com vibração opcional quando um limite é ultrapassado.
     */
    fun dispararNotificacao(
        titulo: String,
        mensagem: String,
        ehCritico: Boolean,
        vibrar: Boolean = true
    ) {
        if (!podeEnviarNotificacoes()) return

        // Intent para abrir o aplicativo diretamente ao tocar na notificação
        val intencaoAbertura = Intent(contexto, MainActivity::class.java).apply {
            flags = Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TASK
        }
        val intencaoPendente = PendingIntent.getActivity(
            contexto,
            0,
            intencaoAbertura,
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val idCanal = if (ehCritico) CANAL_ALERTAS_CRITICOS else CANAL_STATUS_GERAL
        val prioridade = if (ehCritico) NotificationCompat.PRIORITY_MAX else NotificationCompat.PRIORITY_DEFAULT

        val notificacao = NotificationCompat.Builder(contexto, idCanal)
            .setSmallIcon(android.R.drawable.stat_notify_error)
            .setContentTitle(titulo)
            .setContentText(mensagem)
            .setStyle(NotificationCompat.BigTextStyle().bigText(mensagem))
            .setPriority(prioridade)
            .setContentIntent(intencaoPendente)
            .setAutoCancel(true)
            .setDefaults(if (ehCritico) NotificationCompat.DEFAULT_ALL else NotificationCompat.DEFAULT_SOUND)
            .build()

        gerenciadorNotificacoes.notify(geradorIdNotificacao.incrementAndGet(), notificacao)

        if (vibrar) {
            acionarVibracao(ehCritico)
        }
    }

    /**
     * Aciona o motor de vibração do aparelho para fornecer alerta tátil imediato.
     */
    private fun acionarVibracao(ehCritico: Boolean) {
        try {
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                val gerenciadorVibrador = contexto.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager
                val vibrador = gerenciadorVibrador?.defaultVibrator
                val padraoVibracao = if (ehCritico) {
                    VibrationEffect.createWaveform(longArrayOf(0, 200, 100, 400), -1)
                } else {
                    VibrationEffect.createOneShot(150, VibrationEffect.DEFAULT_AMPLITUDE)
                }
                vibrador?.vibrate(padraoVibracao)
            } else {
                @Suppress("DEPRECATION")
                val vibrador = contexto.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
                if (ehCritico) {
                    @Suppress("DEPRECATION")
                    vibrador?.vibrate(longArrayOf(0, 200, 100, 400), -1)
                } else {
                    @Suppress("DEPRECATION")
                    vibrador?.vibrate(150)
                }
            }
        } catch (_: Exception) {
            // Ignora caso o dispositivo não possua motor de vibração disponível
        }
    }
}
