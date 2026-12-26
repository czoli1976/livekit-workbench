package io.github.czoli1976.av2receiver

import android.view.Surface

/** The receiver, in Rust: see android/rust. */
object Native {
    init {
        System.loadLibrary("av2receiver")
    }

    /** Joins the room and receives. Ends the call before it, if any. */
    @JvmStatic external fun join(url: String, token: String, device: String)

    @JvmStatic external fun leave()

    /** Where to draw, or null when the surface goes away. */
    @JvmStatic external fun setSurface(surface: Surface?)

    /** The state of the call as JSON, or null without one. */
    @JvmStatic external fun status(): String?
}
