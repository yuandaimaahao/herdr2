package com.herdr2.android.data

import android.content.Context
import androidx.datastore.preferences.core.edit
import androidx.datastore.preferences.core.stringPreferencesKey
import androidx.datastore.preferences.preferencesDataStore
import com.herdr2.network.ServerProfile
import com.herdr2.proto.JsonRpc
import kotlinx.coroutines.flow.Flow
import kotlinx.coroutines.flow.map
import kotlinx.serialization.encodeToString

private val Context.profileDataStore by preferencesDataStore(name = "herdr2_profiles")

data class StoredProfiles(
    val profiles: List<ServerProfile> = emptyList(),
    val activeProfileId: String? = null,
) {
    val active: ServerProfile?
        get() = profiles.firstOrNull { it.id == activeProfileId } ?: profiles.firstOrNull()
}

class ProfileStore(private val context: Context) {
    private val keyActiveProfile = stringPreferencesKey("active_profile_json")
    private val keyProfilesList = stringPreferencesKey("profiles_list_json")
    private val keyActiveId = stringPreferencesKey("active_profile_id")

    val storedProfiles: Flow<StoredProfiles> = context.profileDataStore.data.map { prefs ->
        val listRaw = prefs[keyProfilesList]
        val list = if (listRaw != null) {
            runCatching { JsonRpc.json.decodeFromString<List<ServerProfile>>(listRaw) }.getOrDefault(emptyList())
        } else {
            // Migrate legacy single-profile entry seamlessly.
            prefs[keyActiveProfile]?.let { raw ->
                runCatching { listOf(JsonRpc.json.decodeFromString<ServerProfile>(raw)) }.getOrDefault(emptyList())
            }.orEmpty()
        }
        val activeId = prefs[keyActiveId] ?: list.firstOrNull()?.id
        StoredProfiles(profiles = list, activeProfileId = activeId)
    }

    val activeProfile: Flow<ServerProfile?> = storedProfiles.map { it.active }

    suspend fun upsertAndActivate(profile: ServerProfile) {
        context.profileDataStore.edit { prefs ->
            val current = prefs[keyProfilesList]
                ?.let { runCatching { JsonRpc.json.decodeFromString<List<ServerProfile>>(it) }.getOrNull() }
                .orEmpty()
                .filterNot { it.id == profile.id || (profile.coreId != null && it.coreId == profile.coreId) }
            val next = current + profile
            prefs[keyProfilesList] = JsonRpc.json.encodeToString(next)
            prefs[keyActiveId] = profile.id
            prefs[keyActiveProfile] = JsonRpc.json.encodeToString(profile)
        }
    }

    suspend fun selectActive(profileId: String) {
        context.profileDataStore.edit { prefs ->
            prefs[keyActiveId] = profileId
        }
    }

    suspend fun removeProfile(profileId: String) {
        context.profileDataStore.edit { prefs ->
            val current = prefs[keyProfilesList]
                ?.let { runCatching { JsonRpc.json.decodeFromString<List<ServerProfile>>(it) }.getOrNull() }
                .orEmpty()
                .filterNot { it.id == profileId }
            prefs[keyProfilesList] = JsonRpc.json.encodeToString(current)
            val nextActive = current.firstOrNull()?.id
            if (nextActive != null) {
                prefs[keyActiveId] = nextActive
            } else {
                prefs.remove(keyActiveId)
                prefs.remove(keyActiveProfile)
            }
        }
    }

    suspend fun clearAll() {
        context.profileDataStore.edit { prefs ->
            prefs.remove(keyActiveProfile)
            prefs.remove(keyProfilesList)
            prefs.remove(keyActiveId)
        }
    }
}
