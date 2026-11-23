package com.example

import com.example.data.BackSenseMqttClient
import com.example.data.parseBackSenseReportsAlerts
import com.example.data.parseBackSenseSnapshot
import com.example.model.SeveridadeRuido
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import java.io.ByteArrayInputStream
import java.io.DataInputStream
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
}

