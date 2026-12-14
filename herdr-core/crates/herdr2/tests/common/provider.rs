use super::Session;
use std::{fs, os::unix::fs::PermissionsExt, path::PathBuf};

pub fn fixture(s: &Session) -> PathBuf {
    let owner = s.root.join("plain workspace");
    fs::create_dir_all(owner.join(".herdr2")).unwrap();
    let hook = owner.join(".herdr2/workspace-provider");
    fs::write(&hook, include_bytes!("fake_workspace_provider.py")).unwrap();
    fs::set_permissions(hook, fs::Permissions::from_mode(0o755)).unwrap();
    owner
}

pub fn trust(s: &Session, owner: &std::path::Path) {
    let config = s.root.join("config/herdr2");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("workspace-providers.json"), serde_json::to_vec(&[owner.canonicalize().unwrap()]).unwrap())
        .unwrap();
}
