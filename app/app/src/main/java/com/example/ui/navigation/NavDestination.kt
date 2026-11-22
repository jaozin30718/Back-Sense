package com.example.ui.navigation

import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.GraphicEq
import androidx.compose.material.icons.filled.Notifications
import androidx.compose.material.icons.filled.Settings
import androidx.compose.material.icons.filled.Timeline
import androidx.compose.ui.graphics.vector.ImageVector

/**
 * Destinos de navegação do aplicativo Monitor de Ruído ESP32.
 */
enum class AppDestination(
    val route: String,
    val title: String,
    val icon: ImageVector
) {
    DASHBOARD("decibelimetro", "Decibelímetro", Icons.Default.GraphicEq),
    HISTORY("historico", "Histórico dB", Icons.Default.Timeline),
    ALERTS("alertas", "Alertas", Icons.Default.Notifications),
    SETTINGS("ajustes", "Ajustes ESP32", Icons.Default.Settings)
}
