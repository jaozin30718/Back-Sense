package com.example

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import com.example.data.BackSenseMqttClient
import com.example.data.BackSenseServerDiscovery
import com.example.data.parseBackSenseReportsAlerts
import com.example.data.parseBackSenseSnapshot
import com.example.data.parseBssrPacket
import com.example.model.SeveridadeRuido
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.ByteArrayInputStream
import java.io.DataInputStream
import java.net.DatagramPacket
import java.net.DatagramSocket
import java.net.InetAddress
import java.nio.charset.StandardCharsets

@RunWith(RobolectricTestRunner::class)
@Config(sdk = [34])
class BackSenseParserTest {

    @Test
    fun `decodifica TelemetrySnapshot real do BackSense 2_0 em modo GLOBAL e por no`() {
        val sampleJson = """
            {
              "selected_node": "Nó A",
              "nodes": [
                {
                  "node_id": "Nó A",
                  "online": true,
                  "protocol": "DET5",
                  "sample_rate": 32000,
                  "pps": 166.7,
                  "loss_pct": 0.0,
                  "spl_db": 78.4,
                  "spl_peak_db": 84.1,
                  "world_angle_deg": 35.0,
                  "confidence": 0.91,
                  "active": true,
                  "paused": false,
                  "codec_mode": "DET5",
                  "gain_db": 12,
                  "rssi_dbm": -58,
                  "peers_count": 2,
                  "led_blinking": true,
                  "mqtt_connected": true
                },
                {
                  "node_id": "Nó B",
                  "online": true,
                  "protocol": "DET5",
                  "sample_rate": 32000,
                  "pps": 166.5,
                  "loss_pct": 0.1,
                  "spl_db": 86.2,
                  "spl_peak_db": 91.0,
                  "world_angle_deg": -45.0,
                  "confidence": 0.87,
                  "active": true,
                  "paused": true,
                  "codec_mode": "DET4",
                  "gain_db": 6,
                  "rssi_dbm": -64,
                  "peers_count": 1,
                  "led_blinking": false
                }
              ],
              "triangulated_sources": [
                {
                  "x": 2.45,
                  "y": 1.80,
                  "label": "Nó A × Nó B",
                  "node_a": "Nó A",
                  "node_b": "Nó B",
                  "confidence": 0.88
                }
              ],
              "nr15": {
                "max_spl_db": 86.2,
                "avg_spl_db": 82.3,
                "dose_8h_pct": 118.1,
                "max_exposure_min": 406.0,
                "level": "CRITICAL",
                "online_count": 2,
                "total_count": 2
              },
              "network": {
                "protocol": "DET5",
                "pps": 166.7,
                "loss_pct": 0.0,
                "fec_recovered": 12,
                "nack_recovered": 3,
                "jitter_ms": 2.1
              },
              "mqtt": {
                "broker_running": true,
                "listen_port": 1883,
                "clients_connected": 3,
                "messages_relayed": 145,
                "external_broker": "",
                "external_connected": false
              }
            }
        """.trimIndent()

        val global = parseBackSenseSnapshot(sampleJson, "GLOBAL", 0f)
        assertNotNull(global)
        global!!
        assertTrue(global.temNoOnline)
        assertEquals(86.2f, global.dbMedido, 0.05f)
        assertEquals("CRITICAL", global.telemetria.nivelNr15)
        assertEquals(118.1f, global.telemetria.dose8hPct, 0.1f)
        assertEquals(12L, global.telemetria.fecRecuperados)
        assertEquals(3L, global.telemetria.nackRecuperados)
        assertEquals(2, global.telemetria.nos.size)
        assertEquals(2.45f, global.telemetria.fontesTrianguladas.first().x, 0.01f)

        val focadoA = parseBackSenseSnapshot(sampleJson, "A", 1.5f)!!
        assertEquals("Nó A", focadoA.noEmFoco)
        assertEquals(79.9f, focadoA.dbMedido, 0.05f)
        val noA = focadoA.telemetria.nos[0]
        val noB = focadoA.telemetria.nos[1]
        assertEquals("DET5", noA.codecMode)
        assertEquals(12, noA.gainDb)
        assertEquals(-58, noA.rssiDbm)
        assertEquals(2, noA.peersCount)
        assertTrue(noA.ledBlinking)
        assertTrue(!noA.paused)
        assertTrue(noB.paused)
        assertEquals("DET4", noB.codecMode)
        assertTrue(noA.mqttConnected)
        assertTrue(focadoA.telemetria.mqttBrokerAtivo)
        assertEquals(3, focadoA.telemetria.mqttClientes)
        assertEquals(145L, focadoA.telemetria.mqttMensagens)
    }

    @Test
    fun `codifica e decodifica pacote PUBLISH MQTT 3_1_1`() {
        val raw = BackSenseMqttClient.encodePublish(
            topic = "backsense/nodes/a/cmd",
            payload = """{"action":"blink","value":30}""".toByteArray(StandardCharsets.UTF_8),
            qos = 1,
            retain = false,
            packetId = 42
        )
        val pkt = BackSenseMqttClient.readPacket(DataInputStream(ByteArrayInputStream(raw)))
        assertNotNull(pkt)
        val parsed = BackSenseMqttClient.parsePublish(pkt!!)!!
        assertEquals("backsense/nodes/a/cmd", parsed.topic)
        assertEquals(1, parsed.qos)
        assertEquals(42, parsed.packetId)
        assertTrue(parsed.payload.contains("\"blink\""))
    }

    @Test
    fun `decodifica alertas NR-15 de api_reports`() {
        val json = """
            {
              "period": "daily",
              "alerts": [
                {
                  "time_label": "20:15:10",
                  "node_id": "Nó B",
                  "type": "CRITICAL",
                  "spl_value": 87.5,
                  "message": "ALERTA NR-15: Limite excedido"
                }
              ]
            }
        """.trimIndent()
        val alertas = parseBackSenseReportsAlerts(json)
        assertEquals(1, alertas.size)
        assertEquals(SeveridadeRuido.CRITICO, alertas[0].severidade)
        assertEquals(87.5f, alertas[0].decibeisRegistrados, 0.01f)
        assertTrue(alertas[0].titulo.contains("Nó B"))
    }

    @Test
    fun `decodifica beacon BSSR valido com portas padrao e portas altas sem sinal`() {
        val pktPadrao = byteArrayOf(
            'B'.code.toByte(), 'S'.code.toByte(), 'S'.code.toByte(), 'R'.code.toByte(),
            (5005 and 0xFF).toByte(), (5005 ushr 8).toByte(),
            (1883 and 0xFF).toByte(), (1883 ushr 8).toByte(),
            (8080 and 0xFF).toByte(), (8080 ushr 8).toByte()
        )
        val res1 = parseBssrPacket(pktPadrao, pktPadrao.size, "/192.168.1.42")
        assertNotNull(res1)
        assertEquals("192.168.1.42", res1!!.host)
        assertEquals(5005, res1.portaUdp)
        assertEquals(1883, res1.portaMqtt)
        assertEquals(8080, res1.portaWeb)

        // Portas com byte alto >= 0x80 para validar decodificacao u16 unsigned LE
        val pktAlto = byteArrayOf(
            'B'.code.toByte(), 'S'.code.toByte(), 'S'.code.toByte(), 'R'.code.toByte(),
            (50001 and 0xFF).toByte(), (50001 ushr 8).toByte(),
            (35000 and 0xFF).toByte(), (35000 ushr 8).toByte(),
            (40000 and 0xFF).toByte(), (40000 ushr 8).toByte()
        )
        val res2 = parseBssrPacket(pktAlto, pktAlto.size, "10.0.0.15")
        assertNotNull(res2)
        assertEquals(50001, res2!!.portaUdp)
        assertEquals(35000, res2.portaMqtt)
        assertEquals(40000, res2.portaWeb)
    }

    @Test
    fun `rejeita pacotes invalidos ou P2P na mesma porta do beacon BSSR`() {
        val p2pBsid = "BSIDA12345678".toByteArray(StandardCharsets.US_ASCII)
        assertNull(parseBssrPacket(p2pBsid, p2pBsid.size, "192.168.1.20"))

        val p2pBscm = "BSCM*1234567".toByteArray(StandardCharsets.US_ASCII)
        assertNull(parseBssrPacket(p2pBscm, p2pBscm.size, "192.168.1.20"))

        val curto = byteArrayOf('B'.code.toByte(), 'S'.code.toByte(), 'S'.code.toByte(), 'R'.code.toByte(), 1, 2, 3, 4, 5)
        assertNull(parseBssrPacket(curto, curto.size, "192.168.1.20"))

        val validBytes = byteArrayOf(
            'B'.code.toByte(), 'S'.code.toByte(), 'S'.code.toByte(), 'R'.code.toByte(),
            (5005 and 0xFF).toByte(), (5005 ushr 8).toByte(),
            (1883 and 0xFF).toByte(), (1883 ushr 8).toByte(),
            (8080 and 0xFF).toByte(), (8080 ushr 8).toByte()
        )
        assertNull(parseBssrPacket(validBytes, validBytes.size, ""))
        assertNull(parseBssrPacket(validBytes, validBytes.size, "0.0.0.0"))

        val portaZero = byteArrayOf(
            'B'.code.toByte(), 'S'.code.toByte(), 'S'.code.toByte(), 'R'.code.toByte(),
            (5005 and 0xFF).toByte(), (5005 ushr 8).toByte(),
            0, 0,
            (8080 and 0xFF).toByte(), (8080 ushr 8).toByte()
        )
        assertNull(parseBssrPacket(portaZero, portaZero.size, "192.168.1.20"))
    }

    @Test
    fun `descobre servidor via datagrama UDP BSSR real em loopback ignorando P2P`() = runBlocking {
        val portaLivre = DatagramSocket(0).use { it.localPort }
        val contexto = ApplicationProvider.getApplicationContext<Context>()
        val discovery = BackSenseServerDiscovery(contexto, portaDescoberta = portaLivre)

        val senderJob = launch(Dispatchers.IO) {
            delay(150)
            DatagramSocket().use { sender ->
                val p2p = "BSIDB00000000".toByteArray(StandardCharsets.US_ASCII)
                val bssr = byteArrayOf(
                    'B'.code.toByte(), 'S'.code.toByte(), 'S'.code.toByte(), 'R'.code.toByte(),
                    (5005 and 0xFF).toByte(), (5005 ushr 8).toByte(),
                    (1883 and 0xFF).toByte(), (1883 ushr 8).toByte(),
                    (8080 and 0xFF).toByte(), (8080 ushr 8).toByte()
                )
                val dest = InetAddress.getByName("127.0.0.1")
                repeat(4) {
                    sender.send(DatagramPacket(p2p, p2p.size, dest, portaLivre))
                    sender.send(DatagramPacket(bssr, bssr.size, dest, portaLivre))
                    delay(120)
                }
            }
        }

        val encontrado = discovery.buscarUmaVez(timeoutMs = 2500L)
        senderJob.cancel()

        assertNotNull(encontrado)
        assertEquals("127.0.0.1", encontrado!!.host)
        assertEquals(5005, encontrado.portaUdp)
        assertEquals(1883, encontrado.portaMqtt)
        assertEquals(8080, encontrado.portaWeb)
    }
}

