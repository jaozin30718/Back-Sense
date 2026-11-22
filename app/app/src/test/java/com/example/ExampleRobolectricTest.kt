package com.example

import android.content.Context
import androidx.test.core.app.ApplicationProvider
import org.junit.Assert.assertEquals
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config

/**
 * Teste com Robolectric para validação de recursos e nome da aplicação no contexto do Android.
 */
@RunWith(RobolectricTestRunner::class)
@Config(sdk = [36])
class ExampleRobolectricTest {

    @Test
    fun `ler nome do aplicativo a partir do contexto`() {
        val contexto = ApplicationProvider.getApplicationContext<Context>()
        val nomeAplicativo = contexto.getString(R.string.app_name)
        assertEquals("Monitor de Ruído ESP32", nomeAplicativo)
    }
}
