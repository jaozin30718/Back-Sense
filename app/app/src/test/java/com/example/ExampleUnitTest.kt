package com.example

import com.example.model.CategoriaRuido
import com.example.model.ConfiguracaoEsp32
import com.example.model.ConfiguracaoLimiarRuido
import com.example.model.LeituraRuido
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Testes unitários locais para validação das classes de modelo acústico e limiares de segurança.
 */
class ExampleUnitTest {

    @Test
    fun testarCategoriasLimiaresRuido() {
        val silencioso = CategoriaRuido.SILENCIOSO
        val prejudicial = CategoriaRuido.PREJUDICIAL

        assertTrue(prejudicial.decibeisMinimos >= 85f)
        assertTrue(silencioso.decibeisMaximos <= 40f)
        assertEquals("Silencioso", silencioso.rotulo)
        assertEquals("Prejudicial / Crítico", prejudicial.rotulo)
    }

    @Test
    fun testarAvaliacaoLimiaresAlerta() {
        val configuracao = ConfiguracaoLimiarRuido(
            limiarAvisoDb = 75.0f,
            limiarCriticoDb = 85.0f,
            alertasAtivos = true
        )

        val picoSonoro = 88.4f
        assertTrue(picoSonoro >= configuracao.limiarCriticoDb)

        val somNormal = 54.0f
        assertFalse(somNormal >= configuracao.limiarAvisoDb)
    }

    @Test
    fun testarValoresPadraoConfiguracaoEsp32() {
        val configuracao = ConfiguracaoEsp32()
        assertEquals("GLOBAL", configuracao.topicoRuido)
        assertEquals(8080, configuracao.portaBroker)
        assertEquals("ws://192.168.0.234:8080/ws/telemetry", configuracao.endpointWsUrl())
        assertFalse(configuracao.modoSimuladoAtivo)
        assertEquals(0.0f, configuracao.ganhoCalibracaoMicrofoneDb, 0.001f)
    }

    @Test
    fun testarValoresPadraoLeituraRuido() {
        val leitura = LeituraRuido(
            decibeisAtuais = 62.5f,
            decibeisPico = 70.0f,
            decibeisMinimo = 42.0f,
            decibeisMaximo = 70.0f,
            leqEquivalente = 58.2f
        )
        assertEquals(62.5f, leitura.decibeisAtuais, 0.001f)
        assertTrue(leitura.decibeisPico >= leitura.decibeisAtuais)
        assertTrue(leitura.decibeisMinimo <= leitura.decibeisAtuais)
    }
}
