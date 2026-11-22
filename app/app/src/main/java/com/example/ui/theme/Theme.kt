package com.example.ui.theme

import android.os.Build
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.dynamicDarkColorScheme
import androidx.compose.material3.dynamicLightColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.LocalContext

private val DarkColorScheme = darkColorScheme(
    primary = CyanNeon,
    onPrimary = Color.Black,
    primaryContainer = Color(0xFF004D40),
    onPrimaryContainer = CyanNeon,
    secondary = EmeraldLive,
    onSecondary = Color.Black,
    secondaryContainer = Color(0xFF003314),
    onSecondaryContainer = EmeraldLive,
    tertiary = AmberWarn,
    onTertiary = Color.Black,
    background = TechSlate900,
    onBackground = TechWhite,
    surface = TechSlate850,
    onSurface = TechWhite,
    surfaceVariant = TechSlate800,
    onSurfaceVariant = TechSlate200,
    outline = TechSlate700,
    outlineVariant = TechSlate600,
    error = CoralAlarm,
    onError = Color.Black
)

private val LightColorScheme = lightColorScheme(
    primary = CyanNeonDark,
    onPrimary = Color.White,
    primaryContainer = Color(0xFFE0F7FA),
    onPrimaryContainer = Color(0xFF006064),
    secondary = Color(0xFF00897B),
    onSecondary = Color.White,
    secondaryContainer = Color(0xFFE0F2F1),
    onSecondaryContainer = Color(0xFF004D40),
    tertiary = Color(0xFFE65100),
    onTertiary = Color.White,
    background = TechLightBg,
    onBackground = TechLightText,
    surface = TechLightSurface,
    onSurface = TechLightText,
    surfaceVariant = TechLightSurfaceVariant,
    onSurfaceVariant = TechLightSubtext,
    outline = TechLightOutline,
    outlineVariant = Color(0xFFB0BEC5),
    error = Color(0xFFD32F2F),
    onError = Color.White
)

@Composable
fun MyApplicationTheme(
    darkTheme: Boolean = true, // Default to sleek tech dark mode for industrial telemetry
    dynamicColor: Boolean = false, // Keep high-contrast custom IoT palette
    content: @Composable () -> Unit
) {
    val colorScheme = if (darkTheme) DarkColorScheme else LightColorScheme
    MaterialTheme(
        colorScheme = colorScheme,
        typography = Typography,
        content = content
    )
}
