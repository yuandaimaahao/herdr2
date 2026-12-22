//! Artifact metadata and external blob storage under `<state>/communication/artifacts`.

use super::*;
use serde_json::json;

impl CommunicationRuntime {
    pub(super) fn artifact_blob_path(&self, artifact_id: &str) -> std::path::PathBuf {
        let safe = !artifact_id.is_empty()
            && artifact_id != "."
            && artifact_id != ".."
            && artifact_id.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'));
        let name = if safe {
            artifact_id.to_string()
        } else {
            format!("x-{}", crate::crypto::sha256_hex(artifact_id.as_bytes()))
        };
        self.artifacts_dir.join(format!("{name}.blob"))
    }

    pub(super) fn write_artifact_blob(&self, artifact_id: &str, content: &str) -> Result<(), RpcError> {
        if let Err(err) = std::fs::create_dir_all(&self.artifacts_dir) {
            return Err(RpcError::internal(format!("create communication artifacts dir: {err}")));
        }
        write_atomic(&self.artifact_blob_path(artifact_id), content.as_bytes())
            .map_err(|e| RpcError::internal(format!("persist artifact {artifact_id:?}: {e}")))
    }

    pub(super) fn remove_artifact_blob(&self, artifact_id: &str) -> Result<(), RpcError> {
        match std::fs::remove_file(self.artifact_blob_path(artifact_id)) {
            Ok(()) => Ok(()),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(RpcError::internal(format!("remove artifact blob {artifact_id:?}: {err}"))),
        }
    }

    pub(super) fn load_artifact_content(&self, artifact: &ArtifactRecord) -> Result<Option<String>, RpcError> {
        let path = self.artifact_blob_path(&artifact.artifact_id);
        match std::fs::read(&path) {
            Ok(bytes) => Ok(Some(String::from_utf8_lossy(&bytes).into_owned())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(artifact.content.clone()),
            Err(err) => Err(RpcError::internal(format!("read artifact blob {:?}: {err}", artifact.artifact_id))),
        }
    }

    /// Moves legacy inline artifact bodies from `communication.json` into external blob files.
    pub(super) fn migrate_artifact_blobs(&self, store: &mut Store) -> Result<bool, RpcError> {
        let ids: Vec<String> = store
            .artifacts
            .values()
            .filter(|artifact| artifact.content.is_some())
            .map(|artifact| artifact.artifact_id.clone())
            .collect();
        let mut changed = false;
        for id in ids {
            if let Some(artifact) = store.artifacts.get_mut(&id)
                && let Some(content) = artifact.content.take()
            {
                self.write_artifact_blob(&id, &content)?;
                changed = true;
            }
        }
        Ok(changed)
    }

    pub fn artifact_read(&self, p: ArtifactReadParams) -> Result<ArtifactRecord, RpcError> {
        let mut store = self.lock();
        let mut artifact = store.artifacts.get(&p.artifact_id).cloned().ok_or_else(|| {
            RpcError::new("not_found", format!("artifact {:?} not found", p.artifact_id), "check the artifact ID")
        })?;
        if artifact.expires_at.is_some_and(|expires| expires <= now_ms()) {
            store.artifacts.remove(&p.artifact_id);
            self.remove_artifact_blob(&p.artifact_id)?;
            let _ = self.save(&mut store);
            self.notify();
            return Err(RpcError::new("not_found", "artifact has expired", "create a new artifact"));
        }
        if artifact.size as usize > MAX_ARTIFACT_BYTES {
            return Err(RpcError::new(
                "invalid_params",
                "artifact exceeds the read limit",
                "read it from its path in pages",
            ));
        }
        artifact.content = self.load_artifact_content(&artifact)?;
        Ok(artifact)
    }

    pub fn artifact_create(&self, p: ArtifactCreateParams) -> Result<ArtifactRecord, RpcError> {
        if p.owner.trim().is_empty() || p.kind.trim().is_empty() || p.path_or_ref.trim().is_empty() {
            return Err(RpcError::invalid_params("owner, kind and path_or_ref are required"));
        }
        let size = p.content.as_deref().map_or(0, str::len);
        if size > MAX_ARTIFACT_BYTES {
            return Err(RpcError::invalid_params(format!("artifact exceeds {MAX_ARTIFACT_BYTES} bytes")));
        }
        let sha256 =
            p.sha256.or_else(|| p.content.as_deref().map(|content| crate::crypto::sha256_hex(content.as_bytes())));
        let artifact_id = p.artifact_id.unwrap_or_else(|| self.id("artifact"));
        let content = p.content;
        if let Some(content) = content.as_deref() {
            self.write_artifact_blob(&artifact_id, content)?;
        }
        let stored = ArtifactRecord {
            artifact_id,
            kind: p.kind,
            path_or_ref: p.path_or_ref,
            sha256,
            size: size as u64,
            owner: p.owner,
            created_at: now_ms(),
            expires_at: p.expires_at,
            content: None,
        };
        let mut store = self.lock();
        self.append_event(
            &mut store,
            &stored.owner,
            &stored.owner,
            "artifact.created",
            None,
            None,
            None,
            json!({"artifact_id": stored.artifact_id, "kind": stored.kind, "size": stored.size, "sha256": stored.sha256}),
        );
        store.index_artifact_expiry(&stored);
        store.artifacts.insert(stored.artifact_id.clone(), stored.clone());
        self.save(&mut store)?;
        self.notify();
        let mut returned = stored;
        returned.content = content;
        Ok(returned)
    }
}
