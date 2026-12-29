package io.github.rumukh.sepulkit.ui

import android.Manifest
import android.content.Context
import android.content.pm.PackageManager
import android.util.Log
import android.util.Size
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts.RequestPermission
import androidx.camera.compose.CameraXViewfinder
import androidx.camera.core.CameraSelector
import androidx.camera.core.ImageAnalysis
import androidx.camera.core.ImageProxy
import androidx.camera.core.Preview
import androidx.camera.core.SessionConfig
import androidx.camera.core.SurfaceRequest
import androidx.camera.core.resolutionselector.ResolutionSelector
import androidx.camera.core.resolutionselector.ResolutionStrategy
import androidx.camera.lifecycle.ProcessCameraProvider
import androidx.camera.lifecycle.awaitInstance
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.compose.LocalLifecycleOwner
import io.github.rumukh.sepulkit.CodeReader
import java.util.concurrent.Executors
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.withTimeoutOrNull

/** Enough for a code that's only a small part of the picture, and little enough for an old phone. */
private val SHARP = Size(1_280, 960)

/** In milliseconds. A code that nobody has seen for so long isn't in the picture any more. */
private const val GONE = 2_000L

@Composable
fun hasCamera(): Boolean {
    val context = LocalContext.current
    return remember {
        context.packageManager.hasSystemFeature(PackageManager.FEATURE_CAMERA_ANY)
    }
}

/** Asks the user whether this app may use the camera, unless they have said yes before. */
@Composable
fun askForCamera(answer: (Boolean) -> Unit): () -> Unit {
    val ask = rememberLauncherForActivityResult(RequestPermission(), answer)
    return { ask.launch(Manifest.permission.CAMERA) }
}

/** Shows what the camera sees until there's a code in it for pairing. [found] gets what it says. */
@Composable
fun Scanner(found: (String) -> Unit, back: () -> Unit) {
    val context = LocalContext.current
    val owner = LocalLifecycleOwner.current
    val touch = LocalHapticFeedback.current
    var picture by remember { mutableStateOf<SurfaceRequest?>(null) }
    var news by remember { mutableStateOf<String?>(null) }
    BackHandler(onBack = back)
    LaunchedEffect(owner) {
        val scan = Scan(context, owner, { picture = it }) { news = it }
        val code = scan.run() ?: return@LaunchedEffect
        touch.performHapticFeedback(HapticFeedbackType.Confirm)
        found(code)
    }
    Column(Modifier.fillMaxSize().background(look.background).navigationBarsPadding()) {
        Bar("Scan the code", "", back)
        Box(Modifier.weight(1f).fillMaxWidth().background(Color.Black), Alignment.Center) {
            picture?.let { CameraXViewfinder(it, Modifier.fillMaxSize(), isTapToFocusEnabled = true) }
            val frame = RoundedCornerShape(24.dp)
            Box(Modifier.fillMaxSize(0.7f).aspectRatio(1f).border(3.dp, Color.White, frame))
        }
        val text = news ?: "Point the phone at the code on your computer's screen."
        val says = Modifier.semantics { liveRegion = LiveRegionMode.Polite }
        Text(text, says.fillMaxWidth().padding(16.dp), style = look.body)
    }
}

/**
 * One time of looking for a code. [show] gets the picture, and [say] what's in the way, or `null` if
 * nothing is any more.
 */
private class Scan(
    private val context: Context,
    private val owner: LifecycleOwner,
    private val show: (SurfaceRequest) -> Unit,
    private val say: (String?) -> Unit,
) {
    private val reader = CodeReader()
    private var pixels = ByteArray(0)

    /** Returns what the code says, or `null` if the camera doesn't work. */
    suspend fun run(): String? =
        try {
            look()
        } catch (problem: CancellationException) {
            throw problem
        } catch (problem: Exception) {
            Log.w("phone", "The camera doesn't work", problem)
            say(BROKEN)
            null
        }

    private suspend fun look(): String {
        val cameras = ProcessCameraProvider.awaitInstance(context)
        val all = listOf(CameraSelector.DEFAULT_BACK_CAMERA, CameraSelector.DEFAULT_FRONT_CAMERA)
        val preview = Preview.Builder().build().apply { setSurfaceProvider(show) }
        val size = ResolutionStrategy.FALLBACK_RULE_CLOSEST_HIGHER_THEN_LOWER
        val sharp =
            ResolutionSelector.Builder().setResolutionStrategy(ResolutionStrategy(SHARP, size)).build()
        val analysis = ImageAnalysis.Builder().setResolutionSelector(sharp).build()
        val thread = Executors.newSingleThreadExecutor()
        val codes = Channel<String>(Channel.CONFLATED)
        analysis.setAnalyzer(thread) { image -> image.use(::read)?.let(codes::trySend) }
        val use = SessionConfig(preview, analysis)
        try {
            val camera = cameras.bindToLifecycle(owner, all.first(cameras::hasCamera), use)
            // Another app may have it at the moment.
            camera.cameraInfo.cameraState.observe(owner) { state ->
                if (state.error != null) say(BROKEN)
            }
            var code = codes.receive()
            while (!CodeReader.isInvitation(code)) {
                say("This code isn't from Sepulkit.")
                val next = withTimeoutOrNull(GONE) { codes.receive() }
                // It isn't in the picture any more, so the user reads again what to do.
                if (next == null) say(null)
                code = next ?: codes.receive()
            }
            return code
        } finally {
            cameras.unbind(use)
            thread.shutdown()
        }
    }

    private fun read(image: ImageProxy): String? {
        val brightness = image.planes[0]
        val count = brightness.buffer.remaining()
        if (pixels.size != count) pixels = ByteArray(count)
        brightness.buffer.get(pixels)
        return reader.read(pixels, brightness.rowStride, image.width, image.height)
    }

    private companion object {
        const val BROKEN = "The camera doesn't work at the moment. You can type the code instead."
    }
}
