//! 磁盘繁忙采样。
//!
//! 用 PDH 的 `\PhysicalDisk(_Total)\% Disk Time` 作为“磁盘是否忙”的判据：
//! 它包含机械盘寻道排队造成的高占用，比单纯看吞吐量更接近“现在扫盘会卡”的体感。
//! 采样失败（PDH 被禁用、计数器本地化、权限不足）时降级为“不门控”，
//! 并在设置页明确标注，而不是悄悄把自动扫描停掉。

use std::time::{Duration, Instant};

pub struct DiskSample {
    pub percent: f64,
    pub available: bool,
    pub note: String,
}

pub struct DiskMeter {
    #[cfg(windows)]
    query: Option<win::Query>,
    last_sample: Option<(Instant, DiskSample)>,
    failures: u32,
}

impl DiskMeter {
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            query: None,
            last_sample: None,
            failures: 0,
        }
    }

    pub fn sample(&mut self) -> DiskSample {
        // 30 秒一次调度 tick，但同一秒内可能被多处调用，这里做 10 秒节流。
        if let Some((at, sample)) = &self.last_sample {
            if at.elapsed() < Duration::from_secs(10) {
                return DiskSample {
                    percent: sample.percent,
                    available: sample.available,
                    note: sample.note.clone(),
                };
            }
        }

        #[cfg(windows)]
        {
            if self.query.is_none() {
                self.query = win::Query::open();
            }
            if let Some(query) = &self.query {
                if let Some(percent) = query.read() {
                    self.failures = 0;
                    let sample = DiskSample {
                        percent: percent.clamp(0.0, 100.0),
                        available: true,
                        note: String::new(),
                    };
                    self.last_sample = Some((Instant::now(), DiskSample {
                        percent: sample.percent,
                        available: true,
                        note: String::new(),
                    }));
                    return sample;
                }
                self.failures += 1;
                if self.failures >= 3 {
                    // 连续失败就重建查询，计数器可能被系统回收了。
                    self.query = None;
                    self.failures = 0;
                }
            }
            let sample = DiskSample {
                percent: 0.0,
                available: false,
                note: "PDH 计数器不可用，磁盘繁忙延迟已停用".into(),
            };
            self.last_sample = Some((Instant::now(), DiskSample {
                percent: 0.0,
                available: false,
                note: sample.note.clone(),
            }));
            return sample;
        }

        #[cfg(not(windows))]
        {
            let sample = DiskSample {
                percent: 0.0,
                available: false,
                note: "当前平台不支持磁盘占用采样，磁盘繁忙延迟已停用".into(),
            };
            self.last_sample = Some((Instant::now(), DiskSample {
                percent: 0.0,
                available: false,
                note: sample.note.clone(),
            }));
            sample
        }
    }
}

#[cfg(windows)]
mod win {
    use windows::core::w;
    use windows::Win32::System::Performance::{
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
        PdhOpenQueryW, PDH_FMT_COUNTERVALUE, PDH_FMT_DOUBLE, PDH_HCOUNTER, PDH_HQUERY,
    };

    pub struct Query {
        query: PDH_HQUERY,
        counter: PDH_HCOUNTER,
    }

    impl Query {
        pub fn open() -> Option<Self> {
            unsafe {
                let mut query = PDH_HQUERY::default();
                if PdhOpenQueryW(None, 0, &mut query) != 0 {
                    return None;
                }
                let mut counter = PDH_HCOUNTER::default();
                if PdhAddEnglishCounterW(query, w!("\\PhysicalDisk(_Total)\\% Disk Time"), 0, &mut counter) != 0 {
                    let _ = PdhCloseQuery(query);
                    return None;
                }
                // % Disk Time 是速率计数器，必须先采两次（间隔 ≥1 秒）才有有效值；
                // 否则启动后的第一次采样会被判成“计数器不可用”，界面短暂误报。
                let _ = PdhCollectQueryData(query);
                std::thread::sleep(std::time::Duration::from_millis(1000));
                let _ = PdhCollectQueryData(query);
                Some(Self { query, counter })
            }
        }

        pub fn read(&self) -> Option<f64> {
            unsafe {
                if PdhCollectQueryData(self.query) != 0 {
                    return None;
                }
                let mut value = PDH_FMT_COUNTERVALUE::default();
                let mut kind = 0u32;
                if PdhGetFormattedCounterValue(
                    self.counter,
                    PDH_FMT_DOUBLE,
                    Some(&mut kind),
                    &mut value,
                ) != 0
                {
                    return None;
                }
                Some(value.Anonymous.doubleValue)
            }
        }
    }

    impl Drop for Query {
        fn drop(&mut self) {
            unsafe {
                let _ = PdhCloseQuery(self.query);
            }
        }
    }
}