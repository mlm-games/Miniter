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

/** BT.709 luminance weights, shared by the saturation and grayscale matrices. */
private val LUMA = floatArrayOf(0.2126f, 0.7152f, 0.0722f)

private fun saturation(factor: Float): Matrix {
    if (factor == 0f) return grayscale()
    val inv = 1f - factor
    val lr = LUMA[0] * inv
    val lg = LUMA[1] * inv
    val lb = LUMA[2] * inv
    return floatArrayOf(
        lr + factor, lg, lb, 0f, 0f,
        lr, lg + factor, lb, 0f, 0f,
        lr, lg, lb + factor, 0f, 0f,
        0f, 0f, 0f, 1f, 0f,
    )
}

private fun grayscale(): Matrix = floatArrayOf(
    LUMA[0], LUMA[1], LUMA[2], 0f, 0f,
    LUMA[0], LUMA[1], LUMA[2], 0f, 0f,
    LUMA[0], LUMA[1], LUMA[2], 0f, 0f,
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
    // Normalised grey axis u = (1, 1, 1) / sqrt(3), so every component is u.
    val u = 1f / kotlin.math.sqrt(3f)
    val off = (1f - cos) * u * u
    val skew = sin * u
    // R = I cos + sin [u]x + (1 - cos) u u^T, written straight into the 4x5 row
    // the colour matrix takes.
    return floatArrayOf(
        cos + off, skew, -skew, 0f, 0f,
        -skew, cos + off, skew, 0f, 0f,
        skew, -skew, cos + off, 0f, 0f,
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

/** 2^exponent, for a fractional exposure stop. */
private fun pow2(exponent: Float): Float =
    kotlin.math.exp(exponent.toDouble() * kotlin.math.ln(2.0)).toFloat()