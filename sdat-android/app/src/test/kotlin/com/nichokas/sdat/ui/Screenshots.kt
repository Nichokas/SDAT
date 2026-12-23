package com.nichokas.sdat.ui

import android.app.Application
import android.graphics.Bitmap
import android.graphics.Canvas
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.ViewRootForTest
import androidx.compose.ui.test.captureToImage
import androidx.compose.ui.test.isDialog
import androidx.compose.ui.test.junit4.v2.createComposeRule
import androidx.compose.ui.test.onRoot
import androidx.core.graphics.createBitmap
import java.io.File
import org.junit.Rule
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode

/** Renders screens to build/screenshots so UI changes can be looked at without a device. */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class, qualifiers = "w800dp-h1333dp-hdpi")
abstract class Screenshots {
    @get:Rule val compose = createComposeRule()

    fun snap(name: String, content: @Composable () -> Unit) {
        compose.setContent(content)
        compose.waitForIdle()
        val dir = File("build/screenshots").apply { mkdirs() }
        File(dir, "$name.png").outputStream().use {
            image().compress(Bitmap.CompressFormat.PNG, 100, it)
        }
    }

    /** A dialog is its own root, whose window captureToImage leaves blank here, so its view is drawn instead. */
    private fun image(): Bitmap {
        val dialog = compose.onAllNodes(isDialog()).fetchSemanticsNodes().lastOrNull() ?: return compose.onRoot().captureToImage().asAndroidBitmap()
        val view = (dialog.root as ViewRootForTest).view
        return compose.runOnIdle { createBitmap(view.width, view.height).also { view.draw(Canvas(it)) } }
    }
}
