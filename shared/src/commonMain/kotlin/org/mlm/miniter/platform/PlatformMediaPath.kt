package org.mlm.miniter.platform

expect fun normalizeMediaUriForPlayback(path: String): String

/** True on the wasmJs target, where the native player surface is a DOM
 *  `<video>` interop element behind the Compose canvas and cannot be the
 *  preview route (see VideoPreviewPanel). */
expect val isWasmPlatform: Boolean
