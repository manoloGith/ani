package com.manolo.ani.exoplayer

import androidx.core.content.FileProvider

/**
 * Proveedor propio para el APK de las actualizaciones (la app ya declara el
 * FileProvider estándar con otra configuración y no pueden coincidir).
 */
class AniUpdateProvider : FileProvider()
