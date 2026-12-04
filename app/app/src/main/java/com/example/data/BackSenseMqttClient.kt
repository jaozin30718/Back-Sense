package com.example.data

import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.OutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.charset.StandardCharsets
import java.util.concurrent.atomic.AtomicInteger

/**
 * Cliente MQTT 3.1.1 leve em Kotlin puro sobre TCP Socket.
 * Dispensa bibliotecas externas de terceiros e suporta CONNECT, SUBSCRIBE (wildcards),
 * PUBLISH (QoS 0/1), PUBACK e PINGREQ/PINGRESP para conexão direta ao Broker `:1883`.
 */
class BackSenseMqttClient(
    private val scope: CoroutineScope,
    private val onConnectionChanged: (Boolean, String?) -> Unit,
    private val onMessageReceived: (topic: String, payload: String) -> Unit
) {
    private var runnerJob: Job? = null
    @Volatile
    private var activeSocket: Socket? = null
    @Volatile
    private var outputStream: OutputStream? = null
    @Volatile
    private var isConnected: Boolean = false
    private val writeLock = Any()
    private val packetIdGen = AtomicInteger(1)
    private val sessionGen = AtomicInteger(0)

    fun start(host: String, port: Int, clientId: String, topics: List<String>) {
        stop()
        val myGen = sessionGen.incrementAndGet()
        runnerJob = scope.launch(Dispatchers.IO) {
            var pingJob: Job? = null
            while (isActive && myGen == sessionGen.get()) {
                var sock: Socket? = null
                try {
                    val s = Socket()
                    s.connect(InetSocketAddress(host, port), 8000)
                    s.tcpNoDelay = true
                    s.soTimeout = 45000
                    sock = s
                    activeSocket = s
                    val out = s.getOutputStream()
                    outputStream = out
                    val input = DataInputStream(s.getInputStream())

                    val connectPkt = encodeConnect(clientId, keepAliveSeconds = 30)
                    synchronized(writeLock) {
                        out.write(connectPkt)
                        out.flush()
                    }

                    val connack = readPacket(input)
                    if (connack == null || connack.packetType != 2 || connack.body.getOrNull(1)?.toInt() != 0) {
                        throw IllegalStateException("CONNACK recusado pelo broker MQTT")
                    }

                    if (topics.isNotEmpty()) {
                        val subPkt = encodeSubscribe(nextPacketId(), topics.map { it to 1 })
                        synchronized(writeLock) {
                            out.write(subPkt)
                            out.flush()
                        }
                    }

                    if (myGen == sessionGen.get()) {
                        isConnected = true
                        onConnectionChanged(true, null)
                    }

                    pingJob = launch {
                        while (isActive && isConnected && myGen == sessionGen.get()) {
                            delay(15_000L)
                            sendRaw(byteArrayOf(0xC0.toByte(), 0x00))
                        }
                    }

                    while (isActive && myGen == sessionGen.get()) {
                        val pkt = readPacket(input) ?: break
                        when (pkt.packetType) {
                            3 -> {
                                val parsed = parsePublish(pkt)
                                if (parsed != null) {
                                    if (parsed.qos == 1 && parsed.packetId != null) {
                                        sendRaw(encodePuback(parsed.packetId))
                                    }
                                    if (myGen == sessionGen.get()) {
                                        onMessageReceived(parsed.topic, parsed.payload)
                                    }
                                }
                            }
                        }
                    }
                } catch (e: Exception) {
                    if (isActive && myGen == sessionGen.get()) {
                        onConnectionChanged(false, e.message ?: e.javaClass.simpleName)
                    }
                } finally {
                    isConnected = false
                    pingJob?.cancel()
                    pingJob = null
                    outputStream = null
                    runCatching { sock?.close() }
                    if (activeSocket === sock) {
                        activeSocket = null
                    }
                }

                if (isActive && myGen == sessionGen.get()) {
                    delay(3000L)
                }
            }
        }
    }

    fun stop() {
        sessionGen.incrementAndGet()
        isConnected = false
        runnerJob?.cancel()
        runnerJob = null
        runCatching {
            val out = outputStream
            if (out != null) {
                synchronized(writeLock) {
                    out.write(byteArrayOf(0xE0.toByte(), 0x00))
                    out.flush()
                }
            }
        }
        runCatching { activeSocket?.close() }
        activeSocket = null
        outputStream = null
    }

    fun publish(topic: String, payload: String, qos: Int = 0, retain: Boolean = false): Boolean {
        val raw = encodePublish(
            topic = topic,
            payload = payload.toByteArray(StandardCharsets.UTF_8),
            qos = qos.coerceIn(0, 1),
            retain = retain,
            packetId = if (qos > 0) nextPacketId() else null
        )
        return sendRaw(raw)
    }

    private fun nextPacketId(): Int {
        val next = packetIdGen.getAndIncrement() and 0xFFFF
        return if (next == 0) nextPacketId() else next
    }

    private fun sendRaw(bytes: ByteArray): Boolean {
        val out = outputStream ?: return false
        return runCatching {
            synchronized(writeLock) {
                out.write(bytes)
                out.flush()
            }
            true
        }.getOrDefault(false)
    }

    companion object {
        data class RawPacket(val packetType: Int, val flags: Int, val body: ByteArray)
        data class ParsedPublish(val topic: String, val qos: Int, val packetId: Int?, val payload: String)

        private fun writeRemainingLength(out: ByteArrayOutputStream, length: Int) {
            var x = length
            do {
                var encodedByte = x % 128
                x /= 128
                if (x > 0) encodedByte = encodedByte or 0x80
                out.write(encodedByte)
            } while (x > 0)
        }

        private fun writeMqttString(out: ByteArrayOutputStream, text: String) {
            val bytes = text.toByteArray(StandardCharsets.UTF_8)
            out.write((bytes.size shr 8) and 0xFF)
            out.write(bytes.size and 0xFF)
            out.write(bytes)
        }

        fun encodeConnect(clientId: String, keepAliveSeconds: Int = 15): ByteArray {
            val body = ByteArrayOutputStream()
            writeMqttString(body, "MQTT")
            body.write(0x04) // MQTT 3.1.1
            body.write(0x02) // Clean Session
            body.write((keepAliveSeconds shr 8) and 0xFF)
            body.write(keepAliveSeconds and 0xFF)
            writeMqttString(body, clientId)

            val out = ByteArrayOutputStream()
            out.write(0x10)
            writeRemainingLength(out, body.size())
            out.write(body.toByteArray())
            return out.toByteArray()
        }

        fun encodeSubscribe(packetId: Int, filters: List<Pair<String, Int>>): ByteArray {
            val body = ByteArrayOutputStream()
            body.write((packetId shr 8) and 0xFF)
            body.write(packetId and 0xFF)
            for ((filter, qos) in filters) {
                writeMqttString(body, filter)
                body.write(qos and 0x03)
            }
            val out = ByteArrayOutputStream()
            out.write(0x82)
            writeRemainingLength(out, body.size())
            out.write(body.toByteArray())
            return out.toByteArray()
        }

        fun encodePublish(
            topic: String,
            payload: ByteArray,
            qos: Int = 0,
            retain: Boolean = false,
            packetId: Int? = null
        ): ByteArray {
            val body = ByteArrayOutputStream()
            writeMqttString(body, topic)
            if (qos > 0) {
                val pid = packetId ?: 1
                body.write((pid shr 8) and 0xFF)
                body.write(pid and 0xFF)
            }
            body.write(payload)

            val hdr = 0x30 or ((qos and 0x03) shl 1) or if (retain) 0x01 else 0x00
            val out = ByteArrayOutputStream()
            out.write(hdr)
            writeRemainingLength(out, body.size())
            out.write(body.toByteArray())
            return out.toByteArray()
        }

        fun encodePuback(packetId: Int): ByteArray = byteArrayOf(
            0x40,
            0x02,
            ((packetId shr 8) and 0xFF).toByte(),
            (packetId and 0xFF).toByte()
        )

        fun readPacket(input: DataInputStream): RawPacket? {
            val first = input.read()
            if (first < 0) return null
            val packetType = (first shr 4) and 0x0F
            val flags = first and 0x0F

            var multiplier = 1
            var remLen = 0
            var digits = 0
            while (true) {
                val encoded = input.readUnsignedByte()
                remLen += (encoded and 0x7F) * multiplier
                digits++
                if ((encoded and 0x80) == 0) break
                if (digits >= 4) return null
                multiplier *= 128
            }

            if (remLen > 256 * 1024) return null
            val body = ByteArray(remLen)
            if (remLen > 0) {
                input.readFully(body)
            }
            return RawPacket(packetType, flags, body)
        }

        fun parsePublish(pkt: RawPacket): ParsedPublish? {
            if (pkt.packetType != 3 || pkt.body.size < 2) return null
            val qos = (pkt.flags shr 1) and 0x03
            val topicLen = ((pkt.body[0].toInt() and 0xFF) shl 8) or (pkt.body[1].toInt() and 0xFF)
            var pos = 2
            if (pos + topicLen > pkt.body.size) return null
            val topic = String(pkt.body, pos, topicLen, StandardCharsets.UTF_8)
            pos += topicLen

            val packetId = if (qos > 0) {
                if (pos + 2 > pkt.body.size) return null
                val pid = ((pkt.body[pos].toInt() and 0xFF) shl 8) or (pkt.body[pos + 1].toInt() and 0xFF)
                pos += 2
                pid
            } else {
                null
            }

            val payload = String(pkt.body, pos, pkt.body.size - pos, StandardCharsets.UTF_8)
            return ParsedPublish(topic, qos, packetId, payload)
        }
    }
}

