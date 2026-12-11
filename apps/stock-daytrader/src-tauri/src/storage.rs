use serde::{de::DeserializeOwned, Serialize};
use std::path::{Path, PathBuf};

use crate::config::{Market, TradingMode};

pub fn data_dir() -> PathBuf {
    dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("stock-daytrader")
}

/// 시장 폴더(판단·컨텍스트·엔진 폴더의 부모). 국장은 기존 루트 그대로, 미장은 `us/`, 비트코인은 `btc/`·`btc-us/`다.
pub fn market_dir_in(root: &Path, market: Market) -> PathBuf {
    match market {
        Market::Kr => root.to_path_buf(),
        Market::Us => root.join("us"),
        Market::Btc => root.join("btc"),
        Market::BtcUs => root.join("btc-us"),
    }
}

/// 엔진 전용 폴더(state·journal·bars·events). 설정은 `data_dir()`, 판단·컨텍스트는 `market_dir_in`에 둔다.
pub fn engine_dir(market: Market, mode: TradingMode) -> PathBuf {
    engine_dir_in(&data_dir(), market, mode)
}

/// `root` 아래 시장·모드별 엔진 폴더
pub fn engine_dir_in(root: &Path, market: Market, mode: TradingMode) -> PathBuf {
    market_dir_in(root, market).join(mode_dir(mode))
}

/// 모드별 폴더 이름
pub fn mode_dir(mode: TradingMode) -> &'static str {
    match mode {
        TradingMode::Paper => "paper",
        TradingMode::Live => "live",
    }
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
    fn us_data_lives_under_us_and_kr_paths_stay() {
        let root = Path::new("/d");
        assert_eq!(engine_dir_in(root, Market::Kr, TradingMode::Paper), Path::new("/d/paper"));
        assert_eq!(engine_dir_in(root, Market::Us, TradingMode::Live), Path::new("/d/us/live"));
        assert_eq!(market_dir_in(root, Market::Us), Path::new("/d/us"));
    }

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
