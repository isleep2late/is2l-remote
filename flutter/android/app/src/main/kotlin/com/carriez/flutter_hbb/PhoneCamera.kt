package com.carriez.flutter_hbb

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.pm.PackageManager
import android.graphics.BitmapFactory
import android.graphics.ImageFormat
import android.hardware.camera2.CameraCaptureSession
import android.hardware.camera2.CameraCharacteristics
import android.hardware.camera2.CameraDevice
import android.hardware.camera2.CameraManager
import android.hardware.camera2.CaptureRequest
import android.media.ImageReader
import android.os.Handler
import android.os.HandlerThread
import android.os.Looper
import android.os.SystemClock
import android.util.Log
import android.util.Size
import android.view.Surface
import androidx.core.app.ActivityCompat
import io.flutter.plugin.common.BinaryMessenger
import io.flutter.plugin.common.MethodCall
import io.flutter.plugin.common.MethodChannel
import java.util.concurrent.atomic.AtomicInteger
import kotlin.math.abs

class PhoneCamera(private val activity: Activity) : MethodChannel.MethodCallHandler {
    companion object {
        const val CHANNEL = "is2l/camera"
        private const val TAG = "PhoneCamera"
        private const val PERMISSION_CODE = 4127
        private const val TARGET_WIDTH = 1280
        private const val TARGET_HEIGHT = 720
        private const val MIN_FRAME_INTERVAL_MS = 66L
        private const val MAX_PENDING = 2
        private const val JPEG_QUALITY: Byte = 70

        fun pickSize(sizes: Array<Size>): Size? {
            val target = TARGET_WIDTH * TARGET_HEIGHT
            return sizes.filter { it.width >= it.height }
                .minByOrNull { abs(it.width * it.height - target) }
                ?: sizes.minByOrNull { abs(it.width * it.height - target) }
        }

        fun jpegOrientation(sensor: Int, displayDegrees: Int, front: Boolean): Int {
            val device = if (front) -displayDegrees else displayDegrees
            return (sensor - device + 360) % 360
        }
    }

    private val main = Handler(Looper.getMainLooper())
    private val pending = AtomicInteger(0)
    private var channel: MethodChannel? = null
    private var thread: HandlerThread? = null
    private var handler: Handler? = null
    private var device: CameraDevice? = null
    private var session: CameraCaptureSession? = null
    private var reader: ImageReader? = null
    private var lastFrame = 0L

    fun attach(messenger: BinaryMessenger) {
        channel = MethodChannel(messenger, CHANNEL).also { it.setMethodCallHandler(this) }
    }

    fun detach() {
        stop()
        channel?.setMethodCallHandler(null)
        channel = null
    }

    override fun onMethodCall(call: MethodCall, result: MethodChannel.Result) {
        when (call.method) {
            "start" -> result.success(start(call.argument<Boolean>("front") ?: true))
            "stop" -> {
                stop()
                result.success(null)
            }
            else -> result.notImplemented()
        }
    }

    private fun displayDegrees(): Int {
        @Suppress("DEPRECATION")
        return when (activity.windowManager.defaultDisplay.rotation) {
            Surface.ROTATION_90 -> 90
            Surface.ROTATION_180 -> 180
            Surface.ROTATION_270 -> 270
            else -> 0
        }
    }

    private fun start(front: Boolean): String {
        if (ActivityCompat.checkSelfPermission(activity, Manifest.permission.CAMERA)
            != PackageManager.PERMISSION_GRANTED
        ) {
            ActivityCompat.requestPermissions(
                activity, arrayOf(Manifest.permission.CAMERA), PERMISSION_CODE
            )
            return "permission"
        }
        stop()
        try {
            val manager = activity.getSystemService(Context.CAMERA_SERVICE) as CameraManager
            val wanted = if (front) {
                CameraCharacteristics.LENS_FACING_FRONT
            } else {
                CameraCharacteristics.LENS_FACING_BACK
            }
            val ids = manager.cameraIdList
            val id = ids.firstOrNull {
                manager.getCameraCharacteristics(it)
                    .get(CameraCharacteristics.LENS_FACING) == wanted
            } ?: ids.firstOrNull() ?: return "no_camera"
            val info = manager.getCameraCharacteristics(id)
            val sizes = info.get(CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP)
                ?.getOutputSizes(ImageFormat.JPEG)
            val size = sizes?.let { pickSize(it) } ?: return "no_camera"
            val isFront = info.get(CameraCharacteristics.LENS_FACING) ==
                CameraCharacteristics.LENS_FACING_FRONT
            val orientation = jpegOrientation(
                info.get(CameraCharacteristics.SENSOR_ORIENTATION) ?: 0,
                displayDegrees(),
                isFront
            )
            val worker = HandlerThread("is2l-camera").also { it.start() }
            val workerHandler = Handler(worker.looper)
            thread = worker
            handler = workerHandler
            val images = ImageReader.newInstance(size.width, size.height, ImageFormat.JPEG, 2)
            images.setOnImageAvailableListener({ onImage(it) }, workerHandler)
            reader = images
            manager.openCamera(id, object : CameraDevice.StateCallback() {
                override fun onOpened(camera: CameraDevice) {
                    device = camera
                    configure(camera, images, orientation, workerHandler)
                }

                override fun onDisconnected(camera: CameraDevice) {
                    stoppedByDevice()
                }

                override fun onError(camera: CameraDevice, error: Int) {
                    Log.e(TAG, "camera error $error")
                    stoppedByDevice()
                }
            }, workerHandler)
            return "ok"
        } catch (e: SecurityException) {
            Log.e(TAG, "start: ${e.message}")
        } catch (e: Exception) {
            Log.e(TAG, "start: ${e.message}")
        }
        stop()
        return "error"
    }

    private fun configure(
        camera: CameraDevice,
        images: ImageReader,
        orientation: Int,
        workerHandler: Handler
    ) {
        try {
            @Suppress("DEPRECATION")
            camera.createCaptureSession(
                listOf(images.surface),
                object : CameraCaptureSession.StateCallback() {
                    override fun onConfigured(configured: CameraCaptureSession) {
                        session = configured
                        try {
                            val request =
                                camera.createCaptureRequest(CameraDevice.TEMPLATE_PREVIEW)
                            request.addTarget(images.surface)
                            request.set(CaptureRequest.JPEG_QUALITY, JPEG_QUALITY)
                            request.set(CaptureRequest.JPEG_ORIENTATION, orientation)
                            configured.setRepeatingRequest(request.build(), null, workerHandler)
                        } catch (e: Exception) {
                            Log.e(TAG, "repeating request: ${e.message}")
                            stoppedByDevice()
                        }
                    }

                    override fun onConfigureFailed(failed: CameraCaptureSession) {
                        Log.e(TAG, "session configuration failed")
                        stoppedByDevice()
                    }
                },
                workerHandler
            )
        } catch (e: Exception) {
            Log.e(TAG, "configure: ${e.message}")
            stoppedByDevice()
        }
    }

    private fun onImage(source: ImageReader) {
        val image = try {
            source.acquireLatestImage()
        } catch (e: Exception) {
            null
        } ?: return
        val now = SystemClock.elapsedRealtime()
        if (now - lastFrame < MIN_FRAME_INTERVAL_MS || pending.get() >= MAX_PENDING) {
            image.close()
            return
        }
        lastFrame = now
        val bytes = try {
            val buffer = image.planes[0].buffer
            ByteArray(buffer.remaining()).also { buffer.get(it) }
        } catch (e: Exception) {
            null
        } finally {
            image.close()
        } ?: return
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeByteArray(bytes, 0, bytes.size, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) return
        pending.incrementAndGet()
        main.post {
            pending.decrementAndGet()
            channel?.invokeMethod(
                "frame",
                mapOf("jpeg" to bytes, "width" to bounds.outWidth, "height" to bounds.outHeight)
            )
        }
    }

    private fun stoppedByDevice() {
        main.post {
            stop()
            channel?.invokeMethod("stopped", null)
        }
    }

    fun stop() {
        try {
            session?.close()
        } catch (e: Exception) {
            Log.d(TAG, "session close: ${e.message}")
        }
        session = null
        try {
            device?.close()
        } catch (e: Exception) {
            Log.d(TAG, "device close: ${e.message}")
        }
        device = null
        reader?.close()
        reader = null
        thread?.quitSafely()
        thread = null
        handler = null
    }
}
