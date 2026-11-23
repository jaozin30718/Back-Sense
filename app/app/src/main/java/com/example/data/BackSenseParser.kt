package com.example.data

import com.example.model.AlertaRuido
import com.example.model.FonteTrianguladaInfo
import com.example.model.NoBackSenseInfo
import com.example.model.SeveridadeRuido
import com.example.model.TelemetriaBackSense
import org.json.JSONObject

data class BackSenseSnapshotParsed(
    val dbMedido: Float,
    val picoInstantaneoDb: Float,
    val noEmFoco: String,
    val temNoOnline: Boolean,
    val telemetria: TelemetriaBackSense
)

/**
 * Normaliza identificadores informados pelo usuário (ex.: "A" -> "Nó A", "global" -> "GLOBAL").
 */
fun normalizarAlvoNo(raw: String): String {
    val limpo = raw.trim()
    if (limpo.isEmpty() || limpo.equals("GLOBAL", ignoreCase = true) || limpo.equals("TODOS", ignoreCase = true)) {
        return "GLOBAL"
    }
    if (limpo.length == 1 && limpo[0].isLetter()) {
        return "Nó ${limpo[0].uppercaseChar()}"
    }
    if (limpo.startsWith("No ", ignoreCase = true) && limpo.length == 4) {
        return "Nó ${limpo[3].uppercaseChar()}"
    }
    return limpo
}

/**
 * Decodifica o JSON `TelemetrySnapshot` enviado em tempo real por `07_BackSense` via `/ws/telemetry`.
 */
fun parseBackSenseSnapshot(
    dadosBrutos: String,
    noAlvoConfigurado: String,
    ganhoOffsetDb: Float
): BackSenseSnapshotParsed? {
    val json = runCatching { JSONObject(dadosBrutos) }.getOrNull() ?: return null

    // Suporte legado para payloads simples {"db": 72.5}
    if (!json.has("nr15") && !json.has("nodes") && json.has("db")) {
        val dbVal = (json.optDouble("db", 40.0).toFloat() + ganhoOffsetDb).coerceIn(25f, 130f)
        return BackSenseSnapshotParsed(
            dbMedido = dbVal,
            picoInstantaneoDb = dbVal,
            noEmFoco = normalizarAlvoNo(noAlvoConfigurado),
            temNoOnline = true,
            telemetria = TelemetriaBackSense(conectadoAoServidor = true, noEmFoco = "ESP32")
        )
    }

    val nodesArr = json.optJSONArray("nodes")
    val nos = mutableListOf<NoBackSenseInfo>()
    if (nodesArr != null) {
        for (i in 0 until nodesArr.length()) {
            val nObj = nodesArr.optJSONObject(i) ?: continue
            nos.add(
                NoBackSenseInfo(
                    nodeId = nObj.optString("node_id", "Nó ?"),
                    online = nObj.optBoolean("online", false),
                    protocol = nObj.optString("protocol", "—"),
                    splDb = nObj.optDouble("spl_db", 0.0).toFloat(),
                    splPeakDb = nObj.optDouble("spl_peak_db", 0.0).toFloat(),
                    worldAngleDeg = nObj.optDouble("world_angle_deg", 0.0).toFloat(),
                    confidence = nObj.optDouble("confidence", 0.0).toFloat(),
                    pps = nObj.optDouble("pps", 0.0).toFloat(),
                    lossPct = nObj.optDouble("loss_pct", 0.0).toFloat(),
                    active = nObj.optBoolean("active", false),
                    paused = nObj.optBoolean("paused", false),
                    codecMode = nObj.optString("codec_mode", "DET5"),
                    gainDb = nObj.optInt("gain_db", 9),
                    rssiDbm = nObj.optInt("rssi_dbm", 0),
                    peersCount = nObj.optInt("peers_count", 0),
                    ledBlinking = nObj.optBoolean("led_blinking", false),
                    mqttConnected = nObj.optBoolean("mqtt_connected", false)
                )
            )
        }
    }

    val triArr = json.optJSONArray("triangulated_sources")
    val fontes = mutableListOf<FonteTrianguladaInfo>()
    if (triArr != null) {
        for (i in 0 until triArr.length()) {
            val tObj = triArr.optJSONObject(i) ?: continue
            fontes.add(
                FonteTrianguladaInfo(
                    x = tObj.optDouble("x", 0.0).toFloat(),
                    y = tObj.optDouble("y", 0.0).toFloat(),
                    label = tObj.optString("label", "Fonte ${i + 1}"),
                    confidence = tObj.optDouble("confidence", 0.0).toFloat()
                )
            )
        }
    }

    val nr15Obj = json.optJSONObject("nr15")
    val maxSplGlobal = nr15Obj?.optDouble("max_spl_db", 0.0)?.toFloat() ?: 0f
    val dose8h = nr15Obj?.optDouble("dose_8h_pct", 0.0)?.toFloat() ?: 0f
    val maxExpMin = if (nr15Obj != null && !nr15Obj.isNull("max_exposure_min")) {
        nr15Obj.optDouble("max_exposure_min", 0.0).toFloat()
    } else {
        null
    }
    val nivelNr15 = nr15Obj?.optString("level", "NORMAL") ?: "NORMAL"
    val onlineCount = nr15Obj?.optInt("online_count", nos.count { it.online }) ?: nos.count { it.online }
    val totalCount = nr15Obj?.optInt("total_count", nos.size) ?: nos.size

    val netObj = json.optJSONObject("network")
    val netProto = netObj?.optString("protocol", "—") ?: "—"
    val netPps = netObj?.optDouble("pps", 0.0)?.toFloat() ?: 0f
    val netLoss = netObj?.optDouble("loss_pct", 0.0)?.toFloat() ?: 0f
    val netFec = netObj?.optLong("fec_recovered", 0L) ?: 0L
    val netNack = netObj?.optLong("nack_recovered", 0L) ?: 0L
    val netJitter = netObj?.optDouble("jitter_ms", 0.0)?.toFloat() ?: 0f

    val mqttObj = json.optJSONObject("mqtt")
    val mqttBrokerAtivo = mqttObj?.optBoolean("broker_running", false) ?: false
    val mqttClientes = mqttObj?.optInt("clients_connected", 0) ?: 0
    val mqttMensagens = mqttObj?.optLong("messages_relayed", 0L) ?: 0L
    val mqttPorta = mqttObj?.optInt("listen_port", 1883) ?: 1883
    val mqttExternoConectado = mqttObj?.optBoolean("external_connected", false) ?: false

    val alvoNorm = normalizarAlvoNo(noAlvoConfigurado)
    val noEncontrado = if (alvoNorm == "GLOBAL") {
        null
    } else {
        nos.firstOrNull { it.nodeId.equals(alvoNorm, ignoreCase = true) }
    }
    val noMaisAltoOnline = nos.filter { it.online }.maxByOrNull { it.splDb }

    val (dbBase, pkBase, focoEfetivo, protoEfetivo) = when {
        noEncontrado != null && noEncontrado.online -> listOf(
            noEncontrado.splDb,
            noEncontrado.splPeakDb,
            noEncontrado.nodeId,
            noEncontrado.protocol
        )
        onlineCount > 0 && maxSplGlobal > 0f -> listOf(
            maxSplGlobal,
            noMaisAltoOnline?.splPeakDb ?: maxSplGlobal,
            if (alvoNorm == "GLOBAL") "GLOBAL" else (noMaisAltoOnline?.nodeId ?: alvoNorm),
            noMaisAltoOnline?.protocol ?: netProto
        )
        noMaisAltoOnline != null -> listOf(
            noMaisAltoOnline.splDb,
            noMaisAltoOnline.splPeakDb,
            noMaisAltoOnline.nodeId,
            noMaisAltoOnline.protocol
        )
        else -> listOf(0f, 0f, alvoNorm, netProto)
    }

    val temNoOnline = onlineCount > 0 || nos.any { it.online }
    val dbFinal = ((dbBase as Float) + ganhoOffsetDb).coerceIn(25f, 130f)
    val pkFinal = ((pkBase as Float) + ganhoOffsetDb).coerceIn(25f, 130f)

    val telemetria = TelemetriaBackSense(
        conectadoAoServidor = true,
        noEmFoco = focoEfetivo as String,
        nivelNr15 = nivelNr15,
        dose8hPct = dose8h,
        tempoMaxExposicaoMin = maxExpMin,
        nosOnline = onlineCount,
        totalNos = totalCount,
        protocoloAtivo = protoEfetivo as String,
        pps = netPps,
        lossPct = netLoss,
        fecRecuperados = netFec,
        nackRecuperados = netNack,
        jitterMs = netJitter,
        nos = nos,
        fontesTrianguladas = fontes,
        mqttBrokerAtivo = mqttBrokerAtivo,
        mqttClientes = mqttClientes,
        mqttMensagens = mqttMensagens,
        mqttPorta = mqttPorta,
        mqttExternoConectado = mqttExternoConectado
    )

    return BackSenseSnapshotParsed(
        dbMedido = if (temNoOnline) dbFinal else 0f,
        picoInstantaneoDb = if (temNoOnline) pkFinal else 0f,
        noEmFoco = telemetria.noEmFoco,
        temNoOnline = temNoOnline,
        telemetria = telemetria
    )
}

/**
 * Decodifica os alertas NR-15 históricos persistidos no SQLite via `/api/reports?period=daily`.
 */
fun parseBackSenseReportsAlerts(jsonStr: String): List<AlertaRuido> {
    val json = runCatching { JSONObject(jsonStr) }.getOrNull() ?: return emptyList()
    val arr = json.optJSONArray("alerts") ?: return emptyList()
    val lista = mutableListOf<AlertaRuido>()
    for (i in 0 until arr.length()) {
        val a = arr.optJSONObject(i) ?: continue
        val tipo = a.optString("type", "WARNING").uppercase()
        val nodeId = a.optString("node_id", "Nó A")
        val timeLabel = a.optString("time_label", "")
        val spl = a.optDouble("spl_value", 0.0).toFloat()
        val msg = a.optString("message", "")
        val severidade = when (tipo) {
            "CRITICAL" -> SeveridadeRuido.CRITICO
            "WARNING" -> SeveridadeRuido.AVISO
            else -> SeveridadeRuido.INFORMATIVO
        }
        val titulo = if (severidade == SeveridadeRuido.CRITICO) {
            "Crítico NR-15 ($nodeId)"
        } else {
            "Atenção NR-15 ($nodeId)"
        }
        lista.add(
            AlertaRuido(
                identificador = "db_${nodeId}_${timeLabel}_${spl.toInt()}",
                decibeisRegistrados = spl,
                severidade = severidade,
                titulo = titulo,
                mensagem = if (timeLabel.isNotBlank()) "[$timeLabel] $msg" else msg,
                carimboTempo = System.currentTimeMillis() - (i * 1000L),
                estaReconhecido = false
            )
        )
    }
    return lista
}

