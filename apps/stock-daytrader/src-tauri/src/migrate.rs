//! 단일 엔진 시절 데이터를 모드별 폴더·키 이름으로 옮긴다(설계 4.1, 4.3).
use std::path::Path;

use chrono::NaiveDate;

use crate::config::TradingMode;
use crate::kis::{key_name, KeyStore, KEY_FIELDS};

/// 예전 루트에 있던 엔진 전용 항목. 지금 기록은 모두 모의다.
const LEGACY: [&str; 4] = ["state.json", "journal", "bars", "kis_token.json"];

#[derive(Debug, PartialEq)]
pub enum MigrationOutcome {
    Migrated,
    /// 이미 옮겼거나 옮길 것이 없다(새 설치).
    AlreadyDone,
}

/// 루트의 엔진 항목을 `backup-<today>.tmp/`와 `paper.tmp/`에 복사하고, 둘 다 끝나면 이름을 바꾼 뒤에만 원본을 지운다.
/// 실패하면 원본은 그대로다.
pub fn run(dir: &Path, today: NaiveDate) -> anyhow::Result<MigrationOutcome> {
    let paper = dir.join("paper");
    let items: Vec<&str> = LEGACY.into_iter().filter(|n| dir.join(n).exists()).collect();
    if paper.exists() || items.is_empty() {
        return Ok(MigrationOutcome::AlreadyDone);
    }
    let backup = dir.join(format!("backup-{today}"));
    let backup_tmp = dir.join(format!("backup-{today}.tmp"));
    let staging = dir.join("paper.tmp");
    let copied = (|| -> anyhow::Result<()> {
        // 남아 있다면 오늘 실패한 시도의 복사본뿐이다(원본은 루트에 그대로 있다).
        for d in [&backup, &backup_tmp, &staging] {
            if d.exists() {
                std::fs::remove_dir_all(d)?;
            }
        }
        for n in &items {
            copy_tree(&dir.join(n), &backup_tmp.join(n))?;
            copy_tree(&dir.join(n), &staging.join(n))?;
        }
        std::fs::rename(&backup_tmp, &backup)?;
        std::fs::rename(&staging, &paper)?;
        Ok(())
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&backup_tmp);
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e.context("데이터 폴더 이전 실패(원본 유지)"));
    }
    for n in &items {
        let p = dir.join(n);
        let r = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        if let Err(e) = r {
            log::warn!("이전 후 루트 {n} 삭제 실패(paper/와 백업에 있음): {e}");
        }
    }
    Ok(MigrationOutcome::Migrated)
}

/// `std::fs::copy`는 권한도 복사한다(토큰 0600 유지).
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        std::fs::create_dir_all(to)?;
        for e in std::fs::read_dir(from)? {
            let e = e?;
            copy_tree(&e.path(), &to.join(e.file_name()))?;
        }
        return Ok(());
    }
    if let Some(p) = to.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::copy(from, to).map(|_| ())
}

/// 예전 키(`app_key` 등)를 `paper/...`로 복사하고, 모든 복사본이 읽혀 같은지 확인한 뒤에만 원본을 지운다.
/// 값은 로그·오류에 넣지 않는다.
pub fn keys(store: &dyn KeyStore) -> anyhow::Result<()> {
    let mut verified = vec![];
    for f in KEY_FIELDS {
        let Some(old) = store.get(f)? else { continue };
        let new = key_name(TradingMode::Paper, f);
        match store.get(&new)? {
            None => store.set(&new, &old)?,
            Some(v) if v != old => continue, // 새 키가 따로 저장돼 있으면 둘 다 건드리지 않는다
            Some(_) => {}
        }
        anyhow::ensure!(store.get(&new)?.as_deref() == Some(old.as_str()), "키체인 {new} 복사 확인 실패(원본 유지)");
        verified.push(f);
    }
    for f in verified {
        store.delete(f)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    fn today() -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, 12, 2).unwrap()
    }

    fn legacy_root() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        let p = d.path();
        std::fs::write(p.join("settings.json"), "{}").unwrap();
        std::fs::write(p.join("state.json"), r#"{"halted":true}"#).unwrap();
        std::fs::create_dir_all(p.join("journal")).unwrap();
        std::fs::write(p.join("journal/2026-12-01.json"), "j").unwrap();
        std::fs::create_dir_all(p.join("bars/2026-12-01")).unwrap();
        std::fs::write(p.join("bars/2026-12-01/kospi200.json"), "b").unwrap();
        std::fs::write(p.join("kis_token.json"), "t").unwrap();
        std::fs::set_permissions(p.join("kis_token.json"), std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::create_dir_all(p.join("judgments")).unwrap();
        d
    }

    #[test]
    fn migrate_moves_root_data_to_paper_with_backup() {
        let d = legacy_root();
        let p = d.path();
        assert_eq!(run(p, today()).unwrap(), MigrationOutcome::Migrated);
        for (rel, body) in [("state.json", r#"{"halted":true}"#), ("journal/2026-12-01.json", "j"), ("bars/2026-12-01/kospi200.json", "b"), ("kis_token.json", "t")] {
            assert_eq!(std::fs::read_to_string(p.join("paper").join(rel)).unwrap(), body, "paper/{rel}");
            assert_eq!(std::fs::read_to_string(p.join("backup-2026-12-02").join(rel)).unwrap(), body, "backup/{rel}");
            assert!(!p.join(rel).exists(), "루트 {rel}는 옮겨졌다");
        }
        let mode = std::fs::metadata(p.join("paper/kis_token.json")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "토큰 파일 권한 유지");
        assert!(p.join("settings.json").exists() && p.join("judgments").exists(), "공유 항목은 루트에 남는다");
    }

    #[test]
    fn migrate_is_idempotent() {
        let d = legacy_root();
        let p = d.path();
        run(p, today()).unwrap();
        std::fs::write(p.join("paper/state.json"), "new").unwrap();
        assert_eq!(run(p, today()).unwrap(), MigrationOutcome::AlreadyDone);
        assert_eq!(std::fs::read_to_string(p.join("paper/state.json")).unwrap(), "new");
        let fresh = tempfile::tempdir().unwrap();
        assert_eq!(run(fresh.path(), today()).unwrap(), MigrationOutcome::AlreadyDone);
        assert!(!fresh.path().join("paper").exists());
    }

    #[test]
    fn migrate_failure_keeps_originals() {
        let d = legacy_root();
        let p = d.path();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o555)).unwrap();
        let r = run(p, today());
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(r.is_err());
        assert!(!p.join("paper").exists());
        assert_eq!(std::fs::read_to_string(p.join("state.json")).unwrap(), r#"{"halted":true}"#);
        assert_eq!(std::fs::read_to_string(p.join("journal/2026-12-01.json")).unwrap(), "j");
        assert!(p.join("bars/2026-12-01/kospi200.json").exists() && p.join("kis_token.json").exists());
    }

    #[test]
    fn migrate_copy_failure_leaves_no_partial_backup() {
        let d = legacy_root();
        let p = d.path();
        let bad = p.join("journal/2026-12-01.json");
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = run(p, today());
        std::fs::set_permissions(&bad, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(r.is_err());
        for left in ["backup-2026-12-02", "backup-2026-12-02.tmp", "paper.tmp", "paper"] {
            assert!(!p.join(left).exists(), "{left}가 남으면 안 된다");
        }
        assert_eq!(std::fs::read_to_string(&bad).unwrap(), "j");
    }

    /// `fail_read`에 든 키는 써도 읽히지 않는다(키체인 쓰기 실패 흉내).
    #[derive(Default)]
    struct MemStore {
        map: RefCell<HashMap<String, String>>,
        fail_read: Vec<String>,
    }

    impl KeyStore for MemStore {
        fn get(&self, key: &str) -> anyhow::Result<Option<String>> {
            Ok(self.map.borrow().get(key).cloned().filter(|_| !self.fail_read.iter().any(|k| k == key)))
        }
        fn set(&self, key: &str, value: &str) -> anyhow::Result<()> {
            self.map.borrow_mut().insert(key.into(), value.into());
            Ok(())
        }
        fn delete(&self, key: &str) -> anyhow::Result<()> {
            self.map.borrow_mut().remove(key);
            Ok(())
        }
    }

    fn legacy_store(fail_read: &[&str]) -> MemStore {
        let s = MemStore { fail_read: fail_read.iter().map(|k| k.to_string()).collect(), ..Default::default() };
        for (k, v) in [("app_key", "K"), ("app_secret", "S"), ("account_no", "12345678-01")] {
            s.set(k, v).unwrap();
        }
        s
    }

    #[test]
    fn keys_move_to_paper_then_originals_deleted() {
        let s = legacy_store(&[]);
        keys(&s).unwrap();
        let m = s.map.borrow().clone();
        assert_eq!(m, HashMap::from([("paper/app_key".into(), "K".into()), ("paper/app_secret".into(), "S".into()), ("paper/account_no".into(), "12345678-01".into())]));
        keys(&s).unwrap();
        assert_eq!(*s.map.borrow(), m, "두 번 돌려도 같다");
    }

    #[test]
    fn keys_keep_originals_when_copy_unreadable() {
        let s = legacy_store(&["paper/app_secret"]);
        assert!(keys(&s).is_err());
        for k in ["app_key", "app_secret", "account_no"] {
            assert!(s.map.borrow().contains_key(k), "원본 {k} 유지");
        }
    }
}
