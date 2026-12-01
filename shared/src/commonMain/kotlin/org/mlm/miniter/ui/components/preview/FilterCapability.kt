package org.mlm.miniter.ui.components.preview

import androidx.compose.ui.graphics.ColorMatrix
import org.mlm.miniter.editor.model.RustBlendModeFilterSnapshot
import org.mlm.miniter.editor.model.RustBrightnessFilterSnapshot
import org.mlm.miniter.editor.model.RustColorGradeFilterSnapshot
import org.mlm.miniter.editor.model.RustContrastFilterSnapshot
import org.mlm.miniter.editor.model.RustGrayscaleFilterSnapshot
import org.mlm.miniter.editor.model.RustHueFilterSnapshot
import org.mlm.miniter.editor.model.RustOpacityFilterSnapshot
import org.mlm.miniter.editor.model.RustSaturationFilterSnapshot
import org.mlm.miniter.editor.model.RustVideoFilterSnapshot

/**
 * Which filters the platform can draw, and which need the Rust composite.
 *
 * The rule is requirements minus capabilities: an exact match goes to the
 * platform, everything else stays on the composite, and nothing is silently
 * downgraded to the plain-video route.
 *
 * Exact on the GPU (a linear colour matrix, or a layer property):
 * brightness, contrast, saturation, hue rotate, grayscale, opacity, transform,
 * rotate, flip, speed, and the linear part of a colour grade. Everything that
 * needs pixels the platform cannot see (chroma key, LUT, mosaic, vignette,
 * posterize, duotone, grain, blur, sharpen, canvas background), blend modes
 * between layers, and masks need the composite.
 */
fun filterNeedsRust(filter: RustVideoFilterSnapshot): Boolean = when (filter) {
    is RustBrightnessFilterSnapshot -> false
    is RustContrastFilterSnapshot -> false
    is RustSaturationFilterSnapshot -> false
    is RustGrayscaleFilterSnapshot -> false
    is RustHueFilterSnapshot -> false
    is RustOpacityFilterSnapshot -> false
    is RustColorGradeFilterSnapshot -> colorGradeNeedsRust(filter)
    is RustBlendModeFilterSnapshot -> true
    else -> true
}

/** The colour grade's linear part is a matrix; the rest is per-pixel work. */
fun colorGradeNeedsRust(filter: RustColorGradeFilterSnapshot): Boolean =
    filter.vibrance != 0f ||
        filter.temperature != 0f ||
        filter.tint != 0f ||
        filter.highlights != 0f ||
        filter.shadows != 0f

/** A 4x5 colour matrix as the twenty floats [ColorMatrix] takes, row-major. */
private typealias Matrix = FloatArray

private fun identity(): Matrix = floatArrayOf(
    1f, 0f, 0f, 0f, 0f,
    0f, 1f, 0f, 0f, 0f,
    0f, 0f, 1f, 0f, 0f,
    0f, 0f, 0f, 1f, 0f,
)

/** `this` followed by `next`: `next` applies to the result of `this`. */
private operator fun Matrix.times(next: Matrix): Matrix {
    val out = Matrix(20)
    for (row in 0 until 4) {
        for (column in 0 until 5) {
            var sum = 0f
            for (k in 0 until 4) {
                sum += this[row * 5 + k] * next[k * 5 + column]
            }
            if (column == 4) sum += this[row * 5 + 4]
            out[row * 5 + column] = sum
        }
    }
    return out
}

private fun toColorMatrix(m: Matrix): ColorMatrix = ColorMatrix(m)

/** The matrix of the enabled filters that have one, in filter order. */
fun colorMatrixOf(filters: List<RustVideoFilterSnapshot>): ColorMatrix? {
    var matrix: Matrix? = null
    for (filter in filters) {
        val step: Matrix? = when (filter) {
            is RustBrightnessFilterSnapshot -> translate(filter.value)
            is RustContrastFilterSnapshot -> scale1(filter.value)
            is RustSaturationFilterSnapshot -> saturation(filter.value)
            is RustGrayscaleFilterSnapshot -> grayscale()
            is RustHueFilterSnapshot -> hueRotate(filter.degrees)
            is RustOpacityFilterSnapshot -> null
            is RustColorGradeFilterSnapshot -> if (colorGradeNeedsRust(filter)) null else colorGrade(filter)
            else -> null
        }
        if (step == null) continue
        matrix = matrix?.times(step) ?: step
    }
    return matrix?.let { toColorMatrix(it) }
}

private fun translate(amount: Float): Matrix =
    identity().also { it[4] += amount; it[9] += amount; it[14] += amount }

private fun scale1(factor: Float): Matrix {
    val pivot = 0.5f
    return identity().also {
        val m = factor
        it[0] = m; it[6] = m; it[12] = m
        it[4] = pivot * (1f - m); it[9] = pivot * (1f - m); it[14] = pivot * (1f - m)
    }
}

private fun saturation(factor: Float): Matrix {
    if (factor == 0f) return grayscale()
    val inv = 1f - factor
    val lr = 0.213f * inv
    val lg = 0.715f * inv
    val lb = 0.072f * inv
    return floatArrayOf(
        lr + factor, lg, lb, 0f, 0f,
        lr, lg + factor, lb, 0f, 0f,
        lr, lg, lb + factor, 0f, 0f,
        0f, 0f, 0f, 1f, 0f,
    )
}

private fun grayscale(): Matrix = floatArrayOf(
    0.2126f, 0.7152f, 0.0722f, 0f, 0f,
    0.2126f, 0.7152f, 0.0722f, 0f, 0f,
    0.2126f, 0.7152f, 0.0722f, 0f, 0f,
    0f, 0f, 0f, 1f, 0f,
)

/**
 * Hue rotation as a rotation of the colour space about the grey axis, built with
 * Rodrigues' formula: the same transform Hue in a colour pipeline applies.
 */
private fun hueRotate(degrees: Float): Matrix {
    if (degrees == 0f) return identity()
    val angle = degrees * (kotlin.math.PI.toFloat() / 180f)
    val cos = kotlin.math.cos(angle)
    val sin = kotlin.math.sin(angle)
    // Normalised grey axis u = (1, 1, 1) / sqrt(3).
    val s = 1f / kotlin.math.sqrt(3f)
    val ux = s; val uy = s; val uz = s
    // R = I cos + sin [u]x + (1 - cos) u u^T, embedded in a 4x5 matrix.
    val cross = floatArrayOf(
        0f, -uz, uy, 0f,
        uz, 0f, -ux, 0f,
        -uy, ux, 0f, 0f,
    )
    val out = FloatArray(16)
    val identity3 = floatArrayOf(
        1f, 0f, 0f,
        0f, 1f, 0f,
        0f, 0f, 1f,
    )
    for (row in 0 until 3) {
        for (column in 0 until 3) {
            out[row * 4 + column] =
                identity3[row * 3 + column] * cos +
                    sin * cross[row * 4 + column] +
                    (1f - cos) *
                    floatArrayOf(ux, uy, uz)[row] * floatArrayOf(ux, uy, uz)[column]
        }
    }
    out[15] = 1f
    return floatArrayOf(
        out[0], out[1], out[2], 0f, 0f,
        out[4], out[5], out[6], 0f, 0f,
        out[8], out[9], out[10], 0f, 0f,
        0f, 0f, 0f, 1f, 0f,
    )
}

/**
 * The linear part of a colour grade, in the order a colour pipeline applies it:
 * exposure (gain in linear light), then lift/gain, then contrast about mid,
 * then brightness, then saturation.
 */
private fun colorGrade(filter: RustColorGradeFilterSnapshot): Matrix {
    var matrix = identity()
    if (filter.exposure != 0f) {
        matrix = matrix.times(scale1(pow2(filter.exposure)))
    }
    if (filter.gain != 1f) {
        matrix = matrix.times(scale1(filter.gain))
    }
    if (filter.lift != 0f) {
        matrix = matrix.times(translate(filter.lift))
    }
    if (filter.contrast != 1f) {
        matrix = matrix.times(scale1(filter.contrast))
    }
    if (filter.brightness != 0f) {
        matrix = matrix.times(translate(filter.brightness))
    }
    if (filter.gamma != 1f) {
        matrix = matrix.times(scale1(1f / filter.gamma))
    }
    if (filter.saturation != 1f) {
        matrix = matrix.times(saturation(filter.saturation))
    }
    return matrix
}

private fun pow2(exponent: Float): Float {
    var result = 1.0
    var remaining = exponent.toDouble()
    while (remaining > 0.0) {
        result *= 2.0
        remaining -= 1.0
    }
    while (remaining < 0.0) {
        result /= 2.0
        remaining += 1.0
    }
    return result.toFloat()
}