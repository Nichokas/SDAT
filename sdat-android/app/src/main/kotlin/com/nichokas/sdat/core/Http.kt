package com.nichokas.sdat.core

import android.content.Context
import androidx.annotation.OptIn
import androidx.media3.common.util.UnstableApi
import androidx.media3.database.StandaloneDatabaseProvider
import androidx.media3.datasource.DefaultHttpDataSource
import androidx.media3.datasource.cache.CacheDataSource
import androidx.media3.datasource.cache.LeastRecentlyUsedCacheEvictor
import androidx.media3.datasource.cache.SimpleCache
import java.io.File
import java.util.concurrent.TimeUnit
import okhttp3.OkHttpClient

/** Shared HTTP client with connection pooling and HTTP/2 across Coil artwork and HLS downloads. */
object SdatHttp {
    val client: OkHttpClient by lazy {
        OkHttpClient.Builder()
            .connectTimeout(30, TimeUnit.SECONDS)
            .readTimeout(30, TimeUnit.SECONDS)
            .build()
    }
}

/** Bounded disk cache for looping animated cover MP4s, released cleanly on eraseAll(). */
@OptIn(UnstableApi::class)
object CoverVideoCache {
    private const val MAX_BYTES = 64L * 1024 * 1024

    @Volatile private var cache: SimpleCache? = null
    @Volatile private var factory: CacheDataSource.Factory? = null

    fun dataSourceFactory(context: Context): CacheDataSource.Factory =
        factory ?: synchronized(this) {
            factory ?: run {
                val app = context.applicationContext
                val dir = File(app.cacheDir, "cover_videos")
                val c = SimpleCache(dir, LeastRecentlyUsedCacheEvictor(MAX_BYTES), StandaloneDatabaseProvider(app))
                cache = c
                val upstream = DefaultHttpDataSource.Factory()
                CacheDataSource.Factory()
                    .setCache(c)
                    .setUpstreamDataSourceFactory(upstream)
                    .setFlags(CacheDataSource.FLAG_IGNORE_CACHE_ON_ERROR)
                    .also { factory = it }
            }
        }

    fun release() = synchronized(this) {
        runCatching { cache?.release() }
        cache = null
        factory = null
    }
}
