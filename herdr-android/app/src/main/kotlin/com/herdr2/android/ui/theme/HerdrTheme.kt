package com.herdr2.android.ui.theme

import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.darkColorScheme
import androidx.compose.material3.lightColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color

private val DarkPalette = darkColorScheme(
    primary = Color(0xFF7CC4FF),
    onPrimary = Color(0xFF002D4B),
    primaryContainer = Color(0xFF0B466E),
    onPrimaryContainer = Color(0xFFCDE9FF),
    secondary = Color(0xFF8CE0B0),
    onSecondary = Color(0xFF003820),
    tertiary = Color(0xFFFFC168),
    background = Color(0xFF0E1117),
    surface = Color(0xFF151A22),
    surfaceVariant = Color(0xFF1E2633),
    onBackground = Color(0xFFE6EDF3),
    onSurface = Color(0xFFE6EDF3),
    onSurfaceVariant = Color(0xFF9BA8B8),
    error = Color(0xFFFF7B72),
)

private val LightPalette = lightColorScheme(
    primary = Color(0xFF0969DA),
    onPrimary = Color.White,
    primaryContainer = Color(0xFFDDF0FF),
    secondary = Color(0xFF1A7F37),
    tertiary = Color(0xFF9A6700),
    background = Color(0xFFF6F8FA),
    surface = Color.White,
    surfaceVariant = Color(0xFFEAEEF2),
    onBackground = Color(0xFF1F2328),
    onSurface = Color(0xFF1F2328),
    onSurfaceVariant = Color(0xFF57606A),
    error = Color(0xFFCF222E),
)

@Composable
fun HerdrTheme(
    darkTheme: Boolean = isSystemInDarkTheme(),
    content: @Composable () -> Unit,
) {
    MaterialTheme(
        colorScheme = if (darkTheme) DarkPalette else LightPalette,
        content = content,
    )
}
