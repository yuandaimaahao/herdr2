package com.herdr2.android

import android.app.Application
import com.herdr2.android.data.HerdrRepository
import com.herdr2.android.service.HerdrNotificationChannels

class HerdrApplication : Application() {
    lateinit var repository: HerdrRepository
        private set

    override fun onCreate() {
        super.onCreate()
        HerdrNotificationChannels.ensureCreated(this)
        repository = HerdrRepository(this)
    }
}
