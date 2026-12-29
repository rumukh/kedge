package io.github.rumukh.sepulkit

import com.google.zxing.BinaryBitmap
import com.google.zxing.DecodeHintType
import com.google.zxing.PlanarYUVLuminanceSource
import com.google.zxing.ReaderException
import com.google.zxing.common.HybridBinarizer
import com.google.zxing.qrcode.QRCodeReader

/** Finds a QR code in what a camera sees. For that, only the brightness of the pixels matters. */
class CodeReader {
    private val reader = QRCodeReader()
    private val hints = mapOf(DecodeHintType.TRY_HARDER to true)

    /**
     * What the code says, or `null` if there's none. [length] is how many bytes each row has, and that
     * can be more than the [width] of the picture.
     */
    fun read(pixels: ByteArray, length: Int, width: Int, height: Int): String? {
        val picture = PlanarYUVLuminanceSource(pixels, length, height, 0, 0, width, height, false)
        return try {
            reader.decode(BinaryBitmap(HybridBinarizer(picture)), hints).text
        } catch (_: ReaderException) {
            // It may only be out of focus, and the next picture is on its way.
            null
        } finally {
            reader.reset()
        }
    }

    companion object {
        /** Whether a computer shows this for pairing. Rust understands the rest of it. */
        fun isInvitation(text: String): Boolean = text.startsWith("SEPULKIT ")
    }
}
