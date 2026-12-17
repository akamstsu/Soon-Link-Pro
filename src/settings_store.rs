use crate::{legacy_data_path, Config, Graph};
use serde_json::Value;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::{fs, io::Write};

fn decode(bytes: &[u8]) -> Option<Value> {
    let data: Value = serde_json::from_slice(bytes).ok()?;
    Graph::from_value(data.get("graph")?.clone())?;
    if let Some(config) = data.get("config") {
        serde_json::from_value::<Config>(config.clone()).ok()?;
    }
    if let Some(scenes) = data.get("scenes") {
        for scene in scenes.as_array()? {
            scene.get("name")?.as_str()?;
            Graph::from_value(scene.get("graph")?.clone())?;
        }
    }
    Some(data)
}

pub fn load(path: &Path) -> (Option<Value>, Option<String>, bool) {
    let backup = path.with_extension("json.bak");
    let legacy = legacy_data_path();
    let old = legacy.with_file_name("patchbay-settings.json");
    let mut invalid = false;
    for candidate in [path, &backup, &legacy, &old] {
        if invalid && candidate != backup {
            break;
        }
        match fs::read(candidate) {
            Ok(bytes) => {
                if let Some(value) = decode(&bytes) {
                    let note = (candidate == backup)
                        .then(|| "已从备份恢复配置，原损坏文件将在保存时单独保留".into());
                    return (Some(value), note, false);
                }
                invalid = true;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            Err(_) => {
                invalid = true;
                break;
            }
        }
    }
    let warning =
        invalid.then(|| "配置不可读，已暂停自动启动和保存，请检查设置文件及 .bak 备份".into());
    (None, warning, invalid)
}

fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let tmp = path.with_extension(format!(
        "{}.tmp",
        path.extension().unwrap().to_string_lossy()
    ));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(tmp, path)
}

pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let backup = path.with_extension("json.bak");
    match fs::read(path) {
        Ok(old) if old == bytes => return Ok(()),
        Ok(old) if decode(&old).is_some() => replace(&backup, &old)?,
        Ok(old) => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos();
            let mut file = fs::File::create_new(path.with_extension(format!("json.bad-{stamp}")))?;
            file.write_all(&old)?;
            file.sync_all()?;
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if !backup.try_exists()? {
                replace(&backup, bytes)?;
            }
        }
        Err(e) => return Err(e),
    }
    replace(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrupt_primary_preserves_backup_and_original_bytes() {
        let dir = std::env::temp_dir().join(format!("slp-store-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let path = dir.join("settings.json");
        let valid = serde_json::json!({"graph":Graph::new(2, 2)}).to_string();
        write(&path, valid.as_bytes()).unwrap();
        fs::write(&path, b"{").unwrap();
        let (data, warning, blocked) = load(&path);
        assert!(data.is_some() && warning.is_some() && !blocked);
        write(&path, valid.as_bytes()).unwrap();
        assert_eq!(
            fs::read_to_string(path.with_extension("json.bak")).unwrap(),
            valid
        );
        assert!(fs::read_dir(&dir).unwrap().flatten().any(|entry| {
            entry.file_name().to_string_lossy().contains(".bad-")
                && fs::read(entry.path()).unwrap() == b"{"
        }));
        fs::remove_dir_all(dir).unwrap();
    }
}
