use serde::{de::DeserializeOwned, Serialize};
use std::path::{Path, PathBuf};

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("stock-daytrader")
}

/// 엔진 전용 폴더(state·journal·bars·kis_token). 설정·판단·컨텍스트는 `data_dir()`에 둔다.
pub fn engine_dir(mode: crate::config::TradingMode) -> PathBuf {
    engine_dir_in(&data_dir(), mode)
}

/// `root` 아래 모드별 엔진 폴더
pub fn engine_dir_in(root: &Path, mode: crate::config::TradingMode) -> PathBuf {
    root.join(match mode {
        crate::config::TradingMode::Paper => "paper",
        crate::config::TradingMode::Live => "live",
    })
}

pub fn write_json_atomic<T: Serialize>(path: &Path, v: &T) -> anyhow::Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v)?)?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

pub fn read_json<T: DeserializeOwned>(path: &Path) -> anyhow::Result<Option<T>> {
    match std::fs::read(path) {
        Ok(b) => Ok(Some(serde_json::from_slice(&b)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_leaves_no_tmp() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("a.json");
        write_json_atomic(&p, &vec![1, 2, 3]).unwrap();
        let tmps = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "tmp"))
            .count();
        assert_eq!(tmps, 0);
        assert_eq!(read_json::<Vec<i32>>(&p).unwrap(), Some(vec![1, 2, 3]));
    }

    #[test]
    fn read_missing_is_none_and_corrupt_is_err() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("x.json");
        assert_eq!(read_json::<Vec<i32>>(&p).unwrap(), None);
        std::fs::write(&p, "{not json").unwrap();
        assert!(read_json::<Vec<i32>>(&p).is_err());
    }
}
