use chrono::NaiveTime;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum StrategyKind {
    OpenEntry,
    RangeRevert { band_pct: f64 },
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

pub fn build_strategy(kind: &StrategyKind) -> Box<dyn Strategy> {
    match kind {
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
