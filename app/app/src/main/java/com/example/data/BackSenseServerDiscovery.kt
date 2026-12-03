package com.example.data

import android.content.Context
import android.net.wifi.WifiManager
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetSocketAddress
import java.net.SocketTimeoutException

const val BSSR_DISCOVERY_PORT = 5008
const val BSSR_PACKET_SIZE = 10

/**
 * Dados anunciados pelo beacon UDP `BSSR` enviado pelo servidor BackSense 2.0 na rede local.
 */
data class DescobertaServidorBackSense(
    val host: String,
    val portaUdp: Int,
    val portaMqtt: Int,
    val portaWeb: Int
)

/**
 * Decodifica um datagrama `BSSR` de 10 bytes (`BSSR` + udp_port u16 LE + mqtt_port u16 LE + web_port u16 LE).
 * Ignora silenciosamente outros pacotes que trafegam na porta 5008 (como P2P `BSID`/`BSCM`).
 */
fun parseBssrPacket(
    bytes: ByteArray,
    length: Int,
    senderHost: String
): DescobertaServidorBackSense? {
    if (length < BSSR_PACKET_SIZE || bytes.size < BSSR_PACKET_SIZE) return null
    if (bytes[0] != 'B'.code.toByte() ||
        bytes[1] != 'S'.code.toByte() ||
        bytes[2] != 'S'.code.toByte() ||
        bytes[3] != 'R'.code.toByte()
    ) {
        return null
    }

    val host = senderHost.trim().removePrefix("/")
    if (host.isEmpty() || host == "0.0.0.0") return null

    val portaUdp = u16Le(bytes, 4)
    val portaMqtt = u16Le(bytes, 6)
    val portaWeb = u16Le(bytes, 8)
    if (portaWeb !in 1..65535 || portaMqtt !in 1..65535) return null

    return DescobertaServidorBackSense(
        host = host,
        portaUdp = portaUdp,
        portaMqtt = portaMqtt,
        portaWeb = portaWeb
    )
}

private fun u16Le(bytes: ByteArray, offset: Int): Int =
    (bytes[offset].toInt() and 0xFF) or ((bytes[offset + 1].toInt() and 0xFF) shl 8)

/**
 * Escuta broadcasts UDP `BSSR` enviados pelo servidor `07_BackSense` na porta 5008
 * para descobrir automaticamente o IP e as portas na rede Wi-Fi local.
 */
class BackSenseServerDiscovery(
    contexto: Context,
    private val portaDescoberta: Int = BSSR_DISCOVERY_PORT
) {
    private val appContext = contexto.applicationContext

    private fun adquirirMulticastLock(): WifiManager.MulticastLock? = runCatching {
        val wifi = appContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager ?: return null
        wifi.createMulticastLock("BackSenseBssrDiscovery").apply {
            setReferenceCounted(false)
            acquire()
        }
    }.getOrNull()

    private fun liberarMulticastLock(lock: WifiManager.MulticastLock?) {
        runCatching {
            if (lock?.isHeld == true) {
                lock.release()
            }
        }
    }

    private fun abrirSocket(soTimeoutMs: Int): DatagramSocket =
        DatagramSocket(null).apply {
            reuseAddress = true
            broadcast = true
            soTimeout = soTimeoutMs
            bind(InetSocketAddress(portaDescoberta))
        }

    /**
     * Executa uma busca pontual por beacon `BSSR` até o prazo máximo informado.
     */
    suspend fun buscarUmaVez(timeoutMs: Long = 3500L): DescobertaServidorBackSense? =
        withContext(Dispatchers.IO) {
            val lock = adquirirMulticastLock()
            var socket: DatagramSocket? = null
            try {
                socket = abrirSocket(soTimeoutMs = 500)
                val buf = ByteArray(64)
                val deadline = System.currentTimeMillis() + timeoutMs
                while (currentCoroutineContext().isActive && System.currentTimeMillis() < deadline) {
                    val pkt = DatagramPacket(buf, buf.size)
                    try {
                        socket.receive(pkt)
                        val descoberto = parseBssrPacket(
                            bytes = pkt.data,
                            length = pkt.length,
                            senderHost = pkt.address?.hostAddress ?: ""
                        )
                        if (descoberto != null) {
                            return@withContext descoberto
                        }
                    } catch (_: SocketTimeoutException) {
                        // Continua aguardando até atingir o timeout total da busca
                    }
                }
                null
            } catch (_: Exception) {
                null
            } finally {
                runCatching { socket?.close() }
                liberarMulticastLock(lock)
            }
        }

    /**
     * Mantém escuta em segundo plano na porta de descoberta enquanto estiver desconectado,
     * permitindo detectar mudanças de IP do servidor ou troca de notebook automaticamente.
     */
    fun iniciarEscutaContinua(
        scope: CoroutineScope,
        onEncontrado: (DescobertaServidorBackSense) -> Unit
    ): Job = scope.launch(Dispatchers.IO) {
        val lock = adquirirMulticastLock()
        var socket: DatagramSocket? = null
        val buf = ByteArray(64)
        try {
            while (isActive) {
                if (socket == null || socket.isClosed) {
                    socket = runCatching { abrirSocket(soTimeoutMs = 1000) }.getOrNull()
                    if (socket == null) {
                        delay(2000)
                        continue
                    }
                }
                val pkt = DatagramPacket(buf, buf.size)
                try {
                    socket.receive(pkt)
                    val descoberto = parseBssrPacket(
                        bytes = pkt.data,
                        length = pkt.length,
                        senderHost = pkt.address?.hostAddress ?: ""
                    )
                    if (descoberto != null) {
                        onEncontrado(descoberto)
                    }
                } catch (_: SocketTimeoutException) {
                    // Timeout curto permite encerrar rapidamente quando o Job for cancelado
                } catch (_: Exception) {
                    runCatching { socket?.close() }
                    socket = null
                    delay(1000)
                }
            }
        } finally {
            runCatching { socket?.close() }
            liberarMulticastLock(lock)
        }
    }
}

