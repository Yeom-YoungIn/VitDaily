use crate::config::Market;
use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};
use std::cmp::Reverse;
use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::Mutex;

const LOG_FILE: &str = "events.jsonl";
static APPEND_LOCK: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum Level {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub at: DateTime<FixedOffset>,
    pub level: Level,
    pub service: String,
    pub message: String,
    pub detail: Option<String>,
}

pub fn append(dir: &Path, event: &Event) {
    if let Err(err) = append_line(dir, event) {
        log::warn!("이벤트 로그 기록 실패: {err:#}");
    }
}

fn append_line(dir: &Path, event: &Event) -> anyhow::Result<()> {
    let mut line = serde_json::to_vec(event)?;
    line.push(b'\n');
    let _guard = APPEND_LOCK.lock().unwrap_or_else(|err| err.into_inner());
    fs::create_dir_all(dir)?;
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .append(true)
        .open(dir.join(LOG_FILE))?;
    // 중단된 마지막 줄이 다음 이벤트를 삼키지 않도록 줄을 먼저 닫는다.
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        let mut last = [0];
        file.read_exact(&mut last)?;
        if last[0] != b'\n' {
            file.write_all(b"\n")?;
        }
    }
    file.write_all(&line)?;
    Ok(())
}

/// 날짜는 그 시장 현지 날짜로 거르고, 시각도 현지 시각으로 바꿔 돌려준다.
pub fn query(
    dir: &Path,
    market: Market,
    from: NaiveDate,
    to: NaiveDate,
    level: Option<Level>,
    service: Option<String>,
    text: Option<String>,
) -> Vec<Event> {
    let file = match File::open(dir.join(LOG_FILE)) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Vec::new(),
        Err(err) => {
            log::warn!("이벤트 로그 조회 실패: {err}");
            return Vec::new();
        }
    };
    let text = text.map(|text| text.trim().to_lowercase());
    let mut events: Vec<Event> = BufReader::new(file)
        .split(b'\n')
        .map_while(Result::ok)
        .filter_map(|line| serde_json::from_slice::<Event>(&line).ok())
        .map(|event| Event { at: market.localize(event.at), ..event })
        .filter(|event: &Event| {
            let date = event.at.date_naive();
            (from..=to).contains(&date)
                && level.is_none_or(|level| event.level == level)
                && service
                    .as_deref()
                    .is_none_or(|service| event.service == service)
                && text.as_deref().is_none_or(|text| {
                    event.message.to_lowercase().contains(text)
                        || event
                            .detail
                            .as_deref()
                            .is_some_and(|detail| detail.to_lowercase().contains(text))
                })
        })
        .collect();
    events.sort_by_key(|event| Reverse(event.at));
    events
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(at: &str, level: Level, service: &str, message: &str, detail: &str) -> Event {
        Event {
            at: DateTime::parse_from_rfc3339(at).unwrap(),
            level,
            service: service.into(),
            message: message.into(),
            detail: Some(detail.into()),
        }
    }

    #[test]
    fn events_append_and_query_filters() {
        let dir = tempfile::tempdir().unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let expected = event(
            "2026-12-01T15:01:00Z",
            Level::Warn,
            "Broker API",
            "재시도",
            "KIS 주문",
        );
        append(dir.path(), &expected);
        append(
            dir.path(),
            &event(
                "2026-12-01T14:59:00Z",
                Level::Warn,
                "Broker API",
                "KIS 주문",
                "",
            ),
        );
        append(
            dir.path(),
            &event(
                "2026-12-02T08:50:00+09:00",
                Level::Info,
                "Broker API",
                "KIS 연결",
                "",
            ),
        );
        append(
            dir.path(),
            &event(
                "2026-12-02T09:00:00+09:00",
                Level::Warn,
                "Order Worker",
                "KIS 주문",
                "",
            ),
        );
        append(
            dir.path(),
            &event(
                "2026-12-02T09:01:00+09:00",
                Level::Warn,
                "Broker API",
                "한도 도달",
                "",
            ),
        );

        assert_eq!(
            query(
                dir.path(),
                Market::Kr,
                day,
                day,
                Some(Level::Warn),
                Some("Broker API".into()),
                Some("kis".into())
            ),
            vec![expected]
        );
        let all = query(dir.path(), Market::Kr, day, day, None, None, None);
        assert_eq!(all.len(), 4);
        assert_eq!(all[0].message, "한도 도달");
    }

    #[test]
    fn us_query_uses_new_york_date_and_time() {
        let dir = tempfile::tempdir().unwrap();
        append(dir.path(), &event("2026-12-03T01:00:00+09:00", Level::Info, "Scheduler", "계획 확정", ""));
        let us_day = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        let found = query(dir.path(), Market::Us, us_day, us_day, None, None, None);
        assert_eq!(found.iter().map(|e| e.at.to_rfc3339()).collect::<Vec<_>>(), ["2026-12-02T11:00:00-05:00"]);
        assert!(query(dir.path(), Market::Kr, us_day, us_day, None, None, None).is_empty(), "국장 날짜로는 다음 날이다");
    }

    #[test]
    fn events_append_recovers_from_partial_tail() {
        let dir = tempfile::tempdir().unwrap();
        let day = NaiveDate::from_ymd_opt(2026, 12, 2).unwrap();
        std::fs::write(dir.path().join("events.jsonl"), b"{\"at\": \"").unwrap();
        let expected = event(
            "2026-12-02T08:50:00+09:00",
            Level::Info,
            "Scheduler",
            "계획 확정",
            "",
        );
        append(dir.path(), &expected);

        assert_eq!(
            query(dir.path(), Market::Kr, day, day, None, None, None),
            vec![expected]
        );
    }
}
