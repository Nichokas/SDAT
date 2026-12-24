package com.nichokas.sdat.core

import android.content.ContentResolver
import android.content.Context
import android.graphics.Bitmap
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.net.Uri
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.core.content.edit
import java.io.ByteArrayOutputStream
import java.security.KeyStore
import java.util.Base64
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import kotlin.coroutines.cancellation.CancellationException
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.tonearm_ffi.AppConfig
import uniffi.tonearm_ffi.FfiException
import uniffi.tonearm_ffi.LoginTokens
import uniffi.tonearm_ffi.Quality
import uniffi.tonearm_ffi.TokenStore
import uniffi.tonearm_ffi.profilePictureUrl
import uniffi.tonearm_ffi.setProfilePicture
import uniffi.tonearm_ffi.sessionChanged

/** TIDAL credentials for the core; the refresh token is encrypted with an Android Keystore key. */
class Session(context: Context) : TokenStore {
    private val app = context.applicationContext
    private val prefs = context.getSharedPreferences("session", Context.MODE_PRIVATE)
    private val tokenLock = Any()
    private var tokenLoaded = false
    private var cachedTokens: LoginTokens? = null

    var signedIn by mutableStateOf(refreshToken() != null)
        private set

    private val picture = mutableStateOf(prefs.getString(PICTURE, null))

    /** Kept with the session so it never outlives the account; cached so the button doesn't flash the placeholder. */
    var profilePicture: String?
        get() = picture.value
        set(url) { picture.value = url; prefs.edit { putString(PICTURE, url) } }

    var uploadingPicture by mutableStateOf(false)
        private set

    /** Read from TIDAL once per run, as on iOS: a later read can still return the picture an upload replaced. */
    var pictureLoaded = false

    /** Makes the picked image the TIDAL profile picture. */
    fun changeProfilePicture(uri: Uri) {
        uploadingPicture = true
        Chrome.actionScope.launch {
            try {
                val jpeg = withContext(Dispatchers.Default) { squareJpeg(app.contentResolver, uri) }
                profilePicture = setProfilePicture(jpeg) ?: runCatching { profilePictureUrl() }.getOrDefault(profilePicture)
                pictureLoaded = true
                Chrome.flash("Profile picture changed")
            } catch (e: CancellationException) {
                throw e
            } catch (e: Exception) {
                val message = friendlyMessage(e)
                // The core words these for the user, such as setting up a TIDAL profile first.
                Chrome.flash(if (e is FfiException.Other) e.detail else message)
            } finally {
                uploadingPicture = false
            }
        }
    }

    private fun readCached(): LoginTokens? = synchronized(tokenLock) {
        if (tokenLoaded) return cachedTokens
        val refresh = prefs.getString(REFRESH, null)?.let(Vault::decrypt)
        val tokens = refresh?.let { LoginTokens(it, prefs.getString(USER, null) ?: "") }
        // Only cache a successful read; transient Keystore failures retry on the next call.
        if (tokens != null) {
            cachedTokens = tokens
            tokenLoaded = true
        }
        tokens
    }

    override fun credentials(): LoginTokens? = readCached()

    override fun refreshToken(): String? = readCached()?.refreshToken

    override fun userId(): String? = readCached()?.userId

    fun signIn(tokens: LoginTokens) {
        val replacing = signedIn
        if (replacing) {
            Handoff.accountChanging()
            AudioCache.purge(keepPlaying = true)
        }
        picture.value = null
        pictureLoaded = false
        // Before the new session is saved, so a process killed in between can't pair it with the old history.
        Recents.clear()
        Discover.reset()
        // A session that failed to restore leaves the previous account's entries behind.
        prefs.edit {
            clear()
            putString(REFRESH, Vault.encrypt(tokens.refreshToken))
            putString(USER, tokens.userId)
        }
        synchronized(tokenLock) {
            cachedTokens = tokens
            tokenLoaded = true
        }
        Favs.clear()
        OwnPlaylists.clear()
        SpotifyImporter.clear()
        AccountTransfer.clear()
        ArtistCache.clear()
        Stats.reset()
        sessionChanged()
        Boot.start(app)
        signedIn = true
        if (replacing) Handoff.accountChanged()
    }

    /** Also the way out of a session TIDAL no longer accepts. Downloads and cached tracks never outlive the account, as on iOS. */
    fun signOut() {
        Live.signOut()
        Handoff.stop()
        Boot.cancel()
        Discover.reset()
        DiscoverCache.of(app).clear()
        Downloads.removeAll()
        prefs.edit { clear() }
        synchronized(tokenLock) {
            cachedTokens = null
            tokenLoaded = true
        }
        picture.value = null
        pictureLoaded = false
        Favs.clear()
        OwnPlaylists.clear()
        SpotifyImporter.clear()
        AccountTransfer.clear()
        ArtistCache.clear()
        Recents.clear()
        Stats.reset()
        sessionChanged()
        signedIn = false
    }

    private companion object {
        const val REFRESH = "refresh_token"
        const val USER = "user_id"
        const val PICTURE = "profile_picture"
    }
}

class Settings(private val configDir: String, private val prefs: Preferences) : AppConfig {
    override fun streamingQuality() = prefs.streamingQuality

    override fun configDir() = configDir
}

internal object Vault {
    private const val ALIAS = "sdat-session"
    private const val IV_BYTES = 12

    fun forget() = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }.deleteEntry(ALIAS)

    private fun key(): SecretKey {
        val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (store.getKey(ALIAS, null) as SecretKey?)?.let { return it }
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply { init(spec) }.generateKey()
    }

    fun encrypt(plain: String): String {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key()) }
        return Base64.getEncoder().encodeToString(cipher.iv + cipher.doFinal(plain.toByteArray()))
    }

    /** Null when the key is gone (app data restored on another device): the user signs in again. */
    fun decrypt(sealed: String): String? = runCatching {
        val bytes = Base64.getDecoder().decode(sealed)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, bytes, 0, IV_BYTES))
        String(cipher.doFinal(bytes, IV_BYTES, bytes.size - IV_BYTES))
    }.getOrNull()
}

/** The centred square of an image, at most 1080 px, as JPEG; ImageDecoder applies the EXIF orientation. */
private fun squareJpeg(resolver: ContentResolver, uri: Uri): ByteArray {
    val image = ImageDecoder.decodeBitmap(ImageDecoder.createSource(resolver, uri)) { decoder, info, _ ->
        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
        decoder.setTargetSampleSize(maxOf(1, minOf(info.size.width, info.size.height) / 1080, maxOf(info.size.width, info.size.height) / 4096))
    }
    val side = minOf(image.width, image.height)
    val scale = minOf(1f, 1080f / side)
    val square = Bitmap.createBitmap(image, (image.width - side) / 2, (image.height - side) / 2, side, side, Matrix().apply { setScale(scale, scale) }, true)
    return ByteArrayOutputStream().also { square.compress(Bitmap.CompressFormat.JPEG, 90, it) }.toByteArray()
}
