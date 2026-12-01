package org.mlm.miniter.rust

import kotlin.js.JsAny
import kotlin.js.JsArray
import kotlin.js.JsNumber

/**
 * Byte arrays across the wasm boundary: Rust hands back a `Uint8Array` (wasm-bindgen
 * maps `Vec<u8>` to one) and receives base64, the convention every byte-carrying
 * entry point here already uses.
 */

/** Copy a JS typed array into a plain JS array of numbers, one pass. */
@JsFun(
    """(typed) => {
    const out = new Array(typed.length);
    for (let i = 0; i < typed.length; i++) {
        out[i] = typed[i];
    }
    return out;
}"""
)
private external fun wasmTypedArrayToJsArray(typed: JsAny): JsArray<JsNumber>

/** A JS `Uint8Array` as a Kotlin [ByteArray]. */
internal fun JsAny.toByteArray(): ByteArray {
    val numbers = wasmTypedArrayToJsArray(this)
    return ByteArray(numbers.length) { index ->
        (numbers[index]?.toDouble()?.toInt() ?: 0).toByte()
    }
}

/** A little-endian u32 out of a byte array. */
internal fun ByteArray.readU32Le(at: Int): Int =
    (this[at].toInt() and 0xFF) or
        ((this[at + 1].toInt() and 0xFF) shl 8) or
        ((this[at + 2].toInt() and 0xFF) shl 16) or
        ((this[at + 3].toInt() and 0xFF) shl 24)
