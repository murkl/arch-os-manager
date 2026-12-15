//! What the machine uses right now, from the kernel's counters.

/// The share in use, from 0 to 1, of the processors, the memory and the root file system, each
/// unknown where it was not read.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Usage {
    pub cpu: Option<f64>,
    pub memory: Option<f64>,
    pub disk: Option<f64>,
}

/// The counters of `/proc/stat`: busy and all ticks since boot.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ticks {
    busy: u64,
    all: u64,
}

impl Ticks {
    pub fn parse(stat: &str) -> Option<Ticks> {
        let fields: Vec<u64> = stat
            .lines()
            .next()?
            .strip_prefix("cpu ")?
            .split_whitespace()
            .map(|f| f.parse().ok())
            .collect::<Option<_>>()?;
        // user to steal. guest and guest_nice are already in user and nice.
        let all: u64 = fields.iter().take(8).sum();
        let idle = fields.get(3)? + fields.get(4).unwrap_or(&0);
        Some(Ticks {
            busy: all.saturating_sub(idle),
            all,
        })
    }

    /// The share of the processors busy between `before` and these counters.
    pub fn since(self, before: Ticks) -> Option<f64> {
        let all = self.all.checked_sub(before.all).filter(|&d| d > 0)?;
        let busy = self.busy.checked_sub(before.busy)?.min(all);
        Some(busy as f64 / all as f64)
    }
}

/// `/proc/meminfo`, in use as what `MemAvailable` leaves, as free counts it.
pub fn memory(meminfo: &str) -> Option<f64> {
    let kib = |key: &str| {
        meminfo.lines().find_map(|l| {
            l.strip_prefix(key)?
                .strip_prefix(':')?
                .split_whitespace()
                .next()?
                .parse::<u64>()
                .ok()
        })
    };
    let (total, available) = (kib("MemTotal")?, kib("MemAvailable")?);
    (total > 0).then(|| total.saturating_sub(available) as f64 / total as f64)
}

/// A file system's blocks as df counts them: what is reserved for root is not available.
pub fn disk(blocks: u64, free: u64, available: u64) -> Option<f64> {
    let used = blocks.saturating_sub(free);
    let usable = used + available;
    (usable > 0).then(|| (used as f64 / usable as f64).min(1.0))
}
