use chrono::{DateTime, Datelike, FixedOffset, NaiveDate, NaiveTime, TimeZone, Utc, Weekday};
use chrono_tz::America::New_York;

use crate::config::{Market, Zone};

pub fn kst() -> FixedOffset {
    FixedOffset::east_opt(9 * 3600).expect("valid offset")
}

pub fn now_kst() -> DateTime<FixedOffset> {
    Utc::now().with_timezone(&kst())
}

/// 시장의 현지 시각. 국장은 KST, 미장은 미국 동부(서머타임 반영)다.
impl Market {
    pub fn now(self) -> DateTime<FixedOffset> {
        self.localize(Utc::now().fixed_offset())
    }

    /// 같은 순간을 그 시장 현지 시각으로 바꾼다.
    pub fn localize(self, at: DateTime<FixedOffset>) -> DateTime<FixedOffset> {
        match self.zone() {
            Zone::Kr => at.with_timezone(&kst()),
            Zone::Us => at.with_timezone(&New_York).fixed_offset(),
        }
    }

    /// 거래일·일지 날짜(현지 날짜)
    pub fn local_date(self, at: DateTime<FixedOffset>) -> NaiveDate {
        self.localize(at).date_naive()
    }

    /// 현지 `date t`. 서머타임 시작으로 없는 시각이면 한 시간 뒤, 겹치면 앞쪽을 쓴다.
    pub fn at(self, date: NaiveDate, t: NaiveTime) -> DateTime<FixedOffset> {
        let local = date.and_time(t);
        match self.zone() {
            Zone::Kr => local.and_local_timezone(kst()).single().expect("fixed offset"),
            Zone::Us => New_York
                .from_local_datetime(&local)
                .earliest()
                .or_else(|| New_York.from_local_datetime(&(local + chrono::Duration::hours(1))).earliest())
                .expect("New York gap is one hour")
                .fixed_offset(),
        }
    }

    /// 정규장 시작(거래소 시간이라 설정값이 아니다)
    pub fn open(self) -> NaiveTime {
        match self.zone() {
            Zone::Kr => NaiveTime::from_hms_opt(9, 0, 0),
            Zone::Us => NaiveTime::from_hms_opt(9, 30, 0),
        }
        .expect("valid time")
    }

    /// 잠자기 방지 시작. 계획 시각 20분 전이다(국장 08:30, 미장 08:50).
    pub fn awake_from(self) -> NaiveTime {
        match self.zone() {
            Zone::Kr => NaiveTime::from_hms_opt(8, 30, 0),
            Zone::Us => NaiveTime::from_hms_opt(8, 50, 0),
        }
        .expect("valid time")
    }

    /// Orca 오전 판단 자동화 실행 시각(앱이 아닌 Orca 일정이라 화면 표시에만 쓴다)
    pub fn judgment_start(self) -> NaiveTime {
        match self.zone() {
            Zone::Kr => NaiveTime::from_hms_opt(8, 20, 0),
            Zone::Us => NaiveTime::from_hms_opt(8, 50, 0),
        }
        .expect("valid time")
    }
}

pub fn is_weekend(d: NaiveDate) -> bool {
    matches!(d.weekday(), Weekday::Sat | Weekday::Sun)
}

pub fn parse_hm(s: &str) -> anyhow::Result<NaiveTime> {
    Ok(NaiveTime::parse_from_str(s, "%H:%M")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekend_detection() {
        assert!(is_weekend(NaiveDate::from_ymd_opt(2026, 12, 5).unwrap()));
        assert!(!is_weekend(NaiveDate::from_ymd_opt(2026, 12, 7).unwrap()));
    }

    fn d(m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, day).unwrap()
    }

    fn kst_text(dt: DateTime<FixedOffset>) -> String {
        dt.with_timezone(&kst()).format("%m-%d %H:%M").to_string()
    }

    #[test]
    fn us_times_follow_new_york_daylight_saving() {
        let hm = |s| parse_hm(s).unwrap();
        // 2026-03-08 서머타임 시작, 2026-11-01 끝
        assert_eq!(kst_text(Market::Us.at(d(3, 6), hm("09:30"))), "03-06 23:30");
        assert_eq!(kst_text(Market::Us.at(d(3, 9), hm("09:30"))), "03-09 22:30");
        assert_eq!(kst_text(Market::Us.at(d(10, 30), hm("16:00"))), "10-31 05:00");
        assert_eq!(kst_text(Market::Us.at(d(11, 2), hm("16:00"))), "11-03 06:00");
        assert_eq!(kst_text(Market::Kr.at(d(3, 9), hm("09:00"))), "03-09 09:00");
        // 서머타임 시작일의 없는 시각(02:30)은 한 시간 뒤로 민다
        assert_eq!(kst_text(Market::Us.at(d(3, 8), hm("02:30"))), "03-08 16:30");
    }

    #[test]
    fn us_trading_date_is_new_york_date_across_kst_midnight() {
        let after_midnight = DateTime::parse_from_rfc3339("2026-12-08T01:30:00+09:00").unwrap();
        assert_eq!(Market::Us.local_date(after_midnight), d(12, 7));
        assert_eq!(Market::Kr.local_date(after_midnight), d(12, 8));
        assert_eq!(Market::Us.at(d(12, 7), parse_hm("11:30").unwrap()).date_naive(), d(12, 7), "at은 그 시장 시간대의 날짜를 유지한다");
    }

    #[test]
    fn parse_hm_ok_and_err() {
        assert_eq!(parse_hm("09:05").unwrap(), NaiveTime::from_hms_opt(9, 5, 0).unwrap());
        assert!(parse_hm("25:00").is_err());
    }
}
