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

#[cfg(test)]
mod tests {
    use super::*;

    /// The head of `/proc/stat`.
    const STAT: &str = "cpu  4000000 1000000 500000 9000000 20000 30000 10000 0 0 0\n\
        cpu0 2000000 500000 250000 4500000 10000 15000 5000 0 0 0\n\
        cpu1 2000000 500000 250000 4500000 10000 15000 5000 0 0 0\n";

    /// Its first line a second later.
    const LATER: &str = "cpu  4000400 1000200 500010 9000380 20005 30004 10001 0 0 0\n";

    #[test]
    fn the_processors_are_busy_for_the_ticks_between_two_readings_that_were_not_idle() {
        let (before, now) = (Ticks::parse(STAT).unwrap(), Ticks::parse(LATER).unwrap());
        // Of 1000 ticks 380 were idle and 5 waited for the disk.
        assert_eq!(now.since(before), Some(615.0 / 1000.0));
        // No time between two readings says nothing, as do counters that started anew.
        assert_eq!(now.since(now), None);
        assert_eq!(before.since(now), None);
        // Without the line of all processors there is nothing to read.
        let one = STAT.split_once('\n').unwrap().1;
        assert_eq!(Ticks::parse(one), None);
    }

    #[test]
    fn memory_in_use_is_what_is_not_available() {
        let meminfo = "MemTotal:       16000000 kB\n\
            MemFree:         2000000 kB\n\
            MemAvailable:   10000000 kB\n\
            Buffers:             100 kB\n\
            Cached:          8000000 kB\n";
        assert_eq!(memory(meminfo), Some(6000000.0 / 16000000.0));
        assert_eq!(memory(meminfo.split_once("MemAvailable").unwrap().0), None);
    }

    #[test]
    fn a_disk_is_as_full_as_df_says() {
        // A Btrfs root, of which `df -B1` prints 245760000000 used, 159744000000 available
        // and 61%.
        let root = disk(100000000, 40000000, 39000000);
        assert_eq!(
            root,
            Some(245760000000.0 / (245760000000.0 + 159744000000.0))
        );
        assert_eq!(root.map(|share| (share * 100.0).ceil()), Some(61.0));
        // /proc has no blocks.
        assert_eq!(disk(0, 0, 0), None);
    }
}
