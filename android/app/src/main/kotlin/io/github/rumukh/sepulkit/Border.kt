package io.github.rumukh.sepulkit

import androidx.annotation.Keep

/**
 * The border to Rust. The other half of it is `android.rs`, and what goes over it is in
 * `Messages.kt`.
 *
 * Nothing here waits. The first use takes a moment, because that loads the library.
 */
@Keep
internal object Border {
    init {
        System.loadLibrary("sepulkit_mobile")
    }

    /** Rust calls this on a thread of its own, one thing after the other. It has to return at once. */
    @Keep
    fun interface Listener {
        fun show(show: ByteArray)
    }

    /** A private key for this phone. It isn't saved anywhere. */
    @JvmStatic external fun newKey(): ByteArray

    /** Starts everything, with a [Listener]. Returns what has gone wrong, if something has. */
    @JvmStatic external fun start(settings: ByteArray, key: ByteArray, listener: Any): String?

    @JvmStatic external fun order(json: ByteArray)
}
