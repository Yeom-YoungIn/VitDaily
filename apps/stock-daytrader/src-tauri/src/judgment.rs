use chrono::{DateTime, FixedOffset, NaiveDate};
use serde::{Deserialize, Serialize};
use std::path::Path;

// 모델이 각 확률을 반올림해 출력할 때 생기는 합계 편차를 허용한다.
const FORECAST_SUM_TOLERANCE: f64 = 0.01;

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Regime {
    Up,
    Down,
    Sideways,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum JudgmentStatus {
    Ok,
    MarketClosed,
    InsufficientData,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Indicators {
    pub sp500_pct: Option<f64>,
    pub nasdaq_pct: Option<f64>,
    pub dow_pct: Option<f64>,
    pub sox_pct: Option<f64>,
    pub us_futures_pct: Option<f64>,
    pub usdkrw: Option<f64>,
    pub usdkrw_change_pct: Option<f64>,
    pub kospi200_prev_pct: Option<f64>,
    pub foreign_net_buy_krw_bn: Option<f64>,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Forecast {
    pub model_version: String,
    pub prompt_version: String,
    #[serde(default)]
    pub inputs: Vec<String>,
    pub p_up: f64,
    pub p_down: f64,
    pub p_sideways: f64,
}

// 평가 필드 오류로 기존 매매 판단까지 탈락시키지 않는다.
fn read_forecast<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<Forecast>, D::Error> {
    let raw = serde_json::Value::deserialize(deserializer)?;
    if raw.is_null() {
        return Ok(None);
    }
    let forecast = match serde_json::from_value::<Forecast>(raw) {
        Ok(forecast) => forecast,
        Err(error) => {
            log::warn!("forecast omitted: {error}");
            return Ok(None);
        }
    };
    let probabilities = [forecast.p_up, forecast.p_down, forecast.p_sideways];
    let valid_version = !forecast.model_version.trim().is_empty()
        && forecast.model_version.trim() != "MODEL_ID"
        && !forecast.prompt_version.trim().is_empty();
    if !valid_version {
        log::warn!("forecast omitted: missing model or prompt version");
        return Ok(None);
    }
    // 이진 부동소수점 합산 오차로 허용 경계가 탈락하지 않도록 한다.
    let min_sum = 1.0 - FORECAST_SUM_TOLERANCE - f64::EPSILON;
    let max_sum = 1.0 + FORECAST_SUM_TOLERANCE + f64::EPSILON;
    if !probabilities.iter().all(|p| (0.0..=1.0).contains(p))
        || !(min_sum..=max_sum).contains(&probabilities.iter().sum::<f64>())
    {
        log::warn!("forecast omitted for {}: invalid probabilities {:?}", forecast.model_version, probabilities);
        return Ok(None);
    }
    Ok(Some(forecast))
}

// forecast 와 같이 잘못된 등급은 버리고 판단은 남긴다(등급 없음은 근거 약함으로 센다).
fn read_evidence_grade<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u8>, D::Error> {
    let raw = serde_json::Value::deserialize(deserializer)?;
    if raw.is_null() {
        return Ok(None);
    }
    match raw.as_u64().filter(|g| (1..=4).contains(g)) {
        Some(g) => Ok(Some(g as u8)),
        None => {
            log::warn!("evidence_grade omitted: invalid value {raw}");
            Ok(None)
        }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Judgment {
    pub schema_version: u32,
    pub date: NaiveDate,
    pub model_id: String,
    pub status: JudgmentStatus,
    pub regime: Option<Regime>,
    #[serde(default, deserialize_with = "read_forecast", skip_serializing_if = "Option::is_none")]
    pub forecast: Option<Forecast>,
    pub confidence: Option<f64>,
    /// 근거 강도 등급(1~4). 1 = 결론을 받칠 관측이 없거나 대안과 우열이 없음
    #[serde(default, deserialize_with = "read_evidence_grade", skip_serializing_if = "Option::is_none")]
    pub evidence_grade: Option<u8>,
    pub reasons: Vec<String>,
    pub indicators: Indicators,
    pub events_today: Vec<String>,
    pub sources: Vec<String>,
    pub written_at: DateTime<FixedOffset>,
}

pub fn load_judgments(dir: &Path, date: NaiveDate, deadline: DateTime<FixedOffset>) -> Vec<Judgment> {
    load_from(&dir.join("judgments").join(date.to_string()), date, deadline)
}

/// 정오 재판단: `judgments/<date>/midday/`를 오전과 같은 규칙으로 읽는다.
pub fn load_midday_judgments(dir: &Path, date: NaiveDate, deadline: DateTime<FixedOffset>) -> Vec<Judgment> {
    load_from(&dir.join("judgments").join(date.to_string()).join("midday"), date, deadline)
}

fn load_from(day_dir: &Path, date: NaiveDate, deadline: DateTime<FixedOffset>) -> Vec<Judgment> {
    let Ok(entries) = std::fs::read_dir(day_dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json"))
        .collect();
    paths.sort();
    // 같은 모델의 파일이 여러 개면 가장 늦게 쓴 것만 남긴다.
    let mut latest: std::collections::BTreeMap<String, Judgment> = std::collections::BTreeMap::new();
    let valid = paths
        .into_iter()
        .filter_map(|p| match crate::storage::read_json::<Judgment>(&p) {
            Ok(Some(j)) => validate(&j, date, deadline).map(|()| j).map_err(|why| log::warn!("judgment {} skipped: {why}", p.display())).ok(),
            Ok(None) => None,
            Err(e) => {
                log::warn!("judgment {} unreadable: {e}", p.display());
                None
            }
        });
    for j in valid {
        if latest.get(&j.model_id).is_none_or(|old| j.written_at > old.written_at) {
            latest.insert(j.model_id.clone(), j);
        }
    }
    latest.into_values().collect()
}

fn validate(j: &Judgment, date: NaiveDate, deadline: DateTime<FixedOffset>) -> Result<(), &'static str> {
    if j.status != JudgmentStatus::Ok {
        return Err("status is not ok");
    }
    if j.regime.is_none() {
        return Err("regime is null");
    }
    if j.date != date {
        return Err("date mismatch");
    }
    if j.written_at > deadline {
        return Err("written after deadline");
    }
    Ok(())
}

pub fn regime_ko(r: Regime) -> &'static str {
    match r {
        Regime::Up => "상승",
        Regime::Down => "하락",
        Regime::Sideways => "횡보",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn json(model: &str, status: &str, regime: &str, written_at: &str) -> String {
        format!(
            r#"{{"schema_version":1,"date":"2026-12-02","model_id":"{model}","status":"{status}","regime":{regime},
"confidence":0.55,"reasons":["a"],"indicators":{{"sp500_pct":0.8,"nasdaq_pct":null,"dow_pct":null,"sox_pct":2.1,
"us_futures_pct":null,"usdkrw":1385.2,"usdkrw_change_pct":null,"kospi200_prev_pct":null,"foreign_net_buy_krw_bn":null}},
"events_today":[],"sources":[],"written_at":"{written_at}"}}"#
        )
    }

    fn setup() -> (tempfile::TempDir, std::path::PathBuf, NaiveDate, DateTime<FixedOffset>) {
        let root = tempfile::tempdir().unwrap();
        let d = root.path().join("judgments/2026-12-02");
        fs::create_dir_all(&d).unwrap();
        let deadline = DateTime::parse_from_rfc3339("2026-12-02T08:45:00+09:00").unwrap();
        (root, d, NaiveDate::from_ymd_opt(2026, 12, 2).unwrap(), deadline)
    }

    #[test]
    fn preserves_only_valid_shadow_forecasts() {
        let (root, d, date, dl) = setup();
        let mut value: serde_json::Value = serde_json::from_str(&json("m", "ok", r#""up""#, "2026-12-02T08:31:12+09:00")).unwrap();
        value["forecast"] = serde_json::json!({
            "model_version": "model-version",
            "prompt_version": "kr-am-v2",
            "p_up": 0.5, "p_down": 0.2, "p_sideways": 0.3,
            "inputs": ["published evidence"]
        });
        let path = d.join("m.json");
        fs::write(&path, value.to_string()).unwrap();
        let v = load_judgments(root.path(), date, dl);
        assert_eq!(serde_json::to_value(&v[0]).unwrap()["forecast"], value["forecast"]);
        value["forecast"].as_object_mut().unwrap().remove("inputs");
        fs::write(&path, value.to_string()).unwrap();
        let partial = load_judgments(root.path(), date, dl);
        assert_eq!(serde_json::to_value(&partial[0]).unwrap()["forecast"]["p_up"], 0.5);
        value["forecast"]["p_up"] = serde_json::json!(0.9);
        fs::write(path, value.to_string()).unwrap();
        let v = load_judgments(root.path(), date, dl);
        assert_eq!(v.len(), 1);
        assert!(serde_json::to_value(&v[0]).unwrap().get("forecast").is_none());
    }

    #[test]
    fn preserves_rounded_forecast_probabilities() {
        let (root, d, date, dl) = setup();
        let mut value: serde_json::Value = serde_json::from_str(&json("m", "ok", r#""up""#, "2026-12-02T08:31:12+09:00")).unwrap();
        value["forecast"] = serde_json::json!({
            "model_version": "model-version",
            "prompt_version": "kr-am-v2",
            "p_up": 0.333, "p_down": 0.333, "p_sideways": 0.333,
            "inputs": []
        });
        fs::write(d.join("m.json"), value.to_string()).unwrap();
        let judgments = load_judgments(root.path(), date, dl);
        assert_eq!(judgments.len(), 1);
        assert_eq!(serde_json::to_value(&judgments[0]).unwrap()["forecast"], value["forecast"]);
    }

    #[test]
    fn drops_forecast_outside_sum_tolerance_but_keeps_judgment() {
        let (root, d, date, dl) = setup();
        let mut value: serde_json::Value = serde_json::from_str(&json("m", "ok", r#""up""#, "2026-12-02T08:31:12+09:00")).unwrap();
        value["forecast"] = serde_json::json!({
            "model_version": "model-version",
            "prompt_version": "kr-am-v2",
            "p_up": 0.5, "p_down": 0.2, "p_sideways": 0.2
        });
        fs::write(d.join("m.json"), value.to_string()).unwrap();
        let judgments = load_judgments(root.path(), date, dl);
        assert_eq!(judgments.len(), 1);
        assert_eq!(judgments[0].regime, Some(Regime::Up));
        assert!(judgments[0].forecast.is_none());
    }

    #[test]
    fn evidence_grade_outside_range_is_dropped_but_keeps_judgment() {
        let (root, d, date, dl) = setup();
        let mut value: serde_json::Value = serde_json::from_str(&json("m", "ok", r#""up""#, "2026-12-02T08:31:12+09:00")).unwrap();
        let grade = |value: &serde_json::Value| {
            fs::write(d.join("m.json"), value.to_string()).unwrap();
            let v = load_judgments(root.path(), date, dl);
            assert_eq!(v.len(), 1, "등급 때문에 판단이 탈락함: {value}");
            v[0].evidence_grade
        };
        assert_eq!(grade(&value), None, "등급 없는 기존 파일");
        value["evidence_grade"] = 4.into();
        assert_eq!(grade(&value), Some(4));
        for bad in [serde_json::json!(5), serde_json::json!(0), serde_json::json!(-1), serde_json::json!("1")] {
            value["evidence_grade"] = bad;
            assert_eq!(grade(&value), None);
        }
    }

    #[test]
    fn loads_valid_judgment() {
        let (root, d, date, dl) = setup();
        fs::write(d.join("m.json"), json("m", "ok", r#""up""#, "2026-12-02T08:31:12+09:00")).unwrap();
        let v = load_judgments(root.path(), date, dl);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].regime, Some(Regime::Up));
    }

    #[test]
    fn midday_judgments_load_from_subdir_with_deadline() {
        let (root, d, date, _) = setup();
        let m = d.join("midday");
        fs::create_dir_all(&m).unwrap();
        let dl = DateTime::parse_from_rfc3339("2026-12-02T12:45:00+09:00").unwrap();
        fs::write(m.join("ok.json"), json("ok", "ok", r#""down""#, "2026-12-02T12:44:00+09:00")).unwrap();
        fs::write(m.join("late.json"), json("late", "ok", r#""up""#, "2026-12-02T12:46:00+09:00")).unwrap();
        fs::write(d.join("morning.json"), json("morning", "ok", r#""up""#, "2026-12-02T08:30:00+09:00")).unwrap();
        let v = load_midday_judgments(root.path(), date, dl);
        assert_eq!(v.iter().map(|j| j.model_id.as_str()).collect::<Vec<_>>(), ["ok"]);
        // 오전 로더는 midday 디렉터리를 건너뛴다.
        let am = load_judgments(root.path(), date, dl);
        assert_eq!(am.iter().map(|j| j.model_id.as_str()).collect::<Vec<_>>(), ["morning"]);
    }

    #[test]
    fn same_model_keeps_latest_written() {
        let (root, d, date, dl) = setup();
        fs::write(d.join("m-late.json"), json("m", "ok", r#""down""#, "2026-12-02T08:40:00+09:00")).unwrap();
        fs::write(d.join("m-zearly.json"), json("m", "ok", r#""up""#, "2026-12-02T08:10:00+09:00")).unwrap();
        let v = load_judgments(root.path(), date, dl);
        assert_eq!(v.iter().map(|j| j.regime).collect::<Vec<_>>(), [Some(Regime::Down)]);
    }

    #[test]
    fn skips_late_tmp_and_closed() {
        let (root, d, date, dl) = setup();
        fs::write(d.join("late.json"), json("late", "ok", r#""up""#, "2026-12-02T08:46:00+09:00")).unwrap();
        fs::write(d.join("x.json.tmp"), json("x", "ok", r#""up""#, "2026-12-02T08:30:00+09:00")).unwrap();
        fs::write(d.join("closed.json"), json("closed", "market_closed", "null", "2026-12-02T08:30:00+09:00")).unwrap();
        fs::write(d.join("bad.json"), "{broken").unwrap();
        assert!(load_judgments(root.path(), date, dl).is_empty());
    }
}
