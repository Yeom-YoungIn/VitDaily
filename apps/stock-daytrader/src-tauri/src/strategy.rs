use chrono::NaiveTime;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StrategyKind {
    OpenEntry,
    RangeRevert { band_pct: f64 },
    /// 첫 분봉부터 `minutes`분 동안의 고가를 그날 처음 넘는 종가에 한 번 진입한다.
    OpeningRangeBreakout { minutes: u32 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bar {
    pub time: NaiveTime,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: u64,
}

pub struct BarContext {
    pub holding: bool,
    pub day_open: f64,
    pub entry_start: NaiveTime,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Enter,
    Exit,
    Hold,
}

/// 하루에 한 인스턴스를 쓴다. 손절·강제 정리는 DaySession 몫이라 여기서 판단하지 않는다.
pub trait Strategy: Send {
    fn rejected_entry(&mut self) {}
    fn on_bar(&mut self, bar: &Bar, ctx: &BarContext) -> Signal;
}

struct OpenEntry {
    entered: bool,
}

struct RangeRevert {
    band_pct: f64,
}

impl Strategy for OpenEntry {
    fn on_bar(&mut self, bar: &Bar, ctx: &BarContext) -> Signal {
        if bar.time < ctx.entry_start || ctx.holding || self.entered {
            return Signal::Hold;
        }
        self.entered = true;
        Signal::Enter
    }
}

impl Strategy for RangeRevert {
    fn on_bar(&mut self, bar: &Bar, ctx: &BarContext) -> Signal {
        if bar.time < ctx.entry_start {
            Signal::Hold
        } else if ctx.holding {
            if bar.close >= ctx.day_open {
                Signal::Exit
            } else {
                Signal::Hold
            }
        } else if bar.close <= ctx.day_open * (1.0 - self.band_pct / 100.0) {
            Signal::Enter
        } else {
            Signal::Hold
        }
    }
}

struct OpeningRangeBreakout {
    minutes: u32,
    /// (구간 시작 시각, 구간 고가)
    range: Option<(NaiveTime, f64)>,
    entered: bool,
}

impl Strategy for OpeningRangeBreakout {
    fn rejected_entry(&mut self) {
        self.entered = false;
    }

    fn on_bar(&mut self, bar: &Bar, ctx: &BarContext) -> Signal {
        let (start, high) = self.range.get_or_insert((bar.time, bar.high));
        if bar.time < *start + chrono::Duration::minutes(self.minutes as i64) {
            *high = high.max(bar.high);
            return Signal::Hold;
        }
        if bar.time < ctx.entry_start || ctx.holding || self.entered || bar.close <= *high {
            return Signal::Hold;
        }
        self.entered = true;
        Signal::Enter
    }
}

pub fn build_strategy(kind: &StrategyKind) -> Box<dyn Strategy> {
    match kind {
        StrategyKind::OpeningRangeBreakout { minutes } => Box::new(OpeningRangeBreakout { minutes: *minutes, range: None, entered: false }),
        StrategyKind::OpenEntry => Box::new(OpenEntry { entered: false }),
        StrategyKind::RangeRevert { band_pct } => Box::new(RangeRevert {
            band_pct: *band_pct,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(h: u32, m: u32) -> NaiveTime {
        NaiveTime::from_hms_opt(h, m, 0).unwrap()
    }

    fn bar(time: NaiveTime, close: f64) -> Bar {
        Bar {
            time,
            open: close,
            high: close,
            low: close,
            close,
            volume: 1,
        }
    }

    fn ctx(holding: bool) -> BarContext {
        BarContext {
            holding,
            day_open: 10_000.0,
            entry_start: t(9, 5),
        }
    }

    #[test]
    fn open_entry_enters_once() {
        let mut s = build_strategy(&StrategyKind::OpenEntry);
        assert_eq!(s.on_bar(&bar(t(9, 4), 10_000.0), &ctx(false)), Signal::Hold);
        assert_eq!(
            s.on_bar(&bar(t(9, 5), 10_000.0), &ctx(false)),
            Signal::Enter
        );
        // 보유 중에는 청산 신호도 내지 않는다
        assert_eq!(s.on_bar(&bar(t(9, 10), 10_000.0), &ctx(true)), Signal::Hold);
        // 손절로 보유가 풀려도 재진입하지 않는다
        assert_eq!(
            s.on_bar(&bar(t(9, 30), 10_000.0), &ctx(false)),
            Signal::Hold
        );
    }

    #[test]
    fn opening_range_breakout_enters_once_above_range_high() {
        let mut s = build_strategy(&StrategyKind::OpeningRangeBreakout { minutes: 15 });
        let c = BarContext { entry_start: t(9, 0), ..ctx(false) };
        assert_eq!(s.on_bar(&Bar { high: 10_100.0, ..bar(t(9, 0), 10_000.0) }, &c), Signal::Hold);
        assert_eq!(s.on_bar(&bar(t(9, 14), 10_090.0), &c), Signal::Hold, "구간 안에서는 진입하지 않는다");
        assert_eq!(s.on_bar(&bar(t(9, 15), 10_100.0), &c), Signal::Hold, "고가와 같으면 돌파가 아니다");
        assert_eq!(s.on_bar(&bar(t(9, 16), 10_120.0), &c), Signal::Enter);
        assert_eq!(s.on_bar(&bar(t(9, 30), 10_200.0), &c), Signal::Hold, "하루 한 번만 진입한다");
    }

    #[test]
    fn range_revert_round_trip() {
        let mut s = build_strategy(&StrategyKind::RangeRevert { band_pct: 0.3 });
        assert_eq!(
            s.on_bar(&bar(t(9, 10), 9_970.0), &ctx(false)),
            Signal::Enter
        );
        assert_eq!(s.on_bar(&bar(t(9, 11), 9_990.0), &ctx(true)), Signal::Hold);
        assert_eq!(s.on_bar(&bar(t(9, 12), 10_000.0), &ctx(true)), Signal::Exit);
    }

    #[test]
    fn range_revert_holds_before_entry_start() {
        let mut s = build_strategy(&StrategyKind::RangeRevert { band_pct: 0.3 });
        assert_eq!(s.on_bar(&bar(t(9, 4), 9_900.0), &ctx(false)), Signal::Hold);
    }
}
