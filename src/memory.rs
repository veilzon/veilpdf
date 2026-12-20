//! Adaptive raw texture-cache budgets for low-RAM Linux machines.

/// Raw pixel budgets for rendered textures. These count texture payload bytes
/// (base previews, tiles, thumbnails); GTK/PDFium overhead is separate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemoryBudget {
    pub base_bytes: usize,
    pub tile_bytes: usize,
    pub thumb_bytes: usize,
}

impl MemoryBudget {
    /// Normal budget: 16 + 32 + 8 = 56 MiB total.
    pub const NORMAL: Self = Self {
        base_bytes: 16 * 1024 * 1024,
        tile_bytes: 32 * 1024 * 1024,
        thumb_bytes: 8 * 1024 * 1024,
    };

    /// Tight-memory budget: 8 + 16 + 4 = 28 MiB total.
    pub const LOW: Self = Self {
        base_bytes: 8 * 1024 * 1024,
        tile_bytes: 16 * 1024 * 1024,
        thumb_bytes: 4 * 1024 * 1024,
    };

    pub fn total_bytes(&self) -> usize {
        self.base_bytes + self.tile_bytes + self.thumb_bytes
    }
}

/// Parses `MemAvailable:` from `/proc/meminfo` content into bytes.
pub fn parse_mem_available_bytes(text: &str) -> Option<u64> {
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("MemAvailable:") else {
            continue;
        };
        let mut parts = rest.split_whitespace();
        let value: u64 = parts.next()?.parse().ok()?;
        if parts.next()? != "kB" {
            return None;
        }
        return value.checked_mul(1024);
    }
    None
}

/// Chooses a budget from available system memory. Below 768 MiB available the
/// tight budget is used; unknown availability keeps the normal budget.
pub fn budget_for_available(available_bytes: Option<u64>) -> MemoryBudget {
    const LOW_THRESHOLD_BYTES: u64 = 768 * 1024 * 1024;
    match available_bytes {
        Some(available) if available < LOW_THRESHOLD_BYTES => MemoryBudget::LOW,
        _ => MemoryBudget::NORMAL,
    }
}

/// Detects the current memory budget from `/proc/meminfo`.
pub fn detect_budget() -> MemoryBudget {
    let text = std::fs::read_to_string("/proc/meminfo").ok();
    budget_for_available(text.as_deref().and_then(parse_mem_available_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mem_available_from_proc_meminfo() {
        let sample = "MemTotal:        2048000 kB\nMemFree:          100000 kB\nMemAvailable:     524288 kB\nBuffers: 1 kB\n";
        assert_eq!(parse_mem_available_bytes(sample), Some(524_288u64 * 1024));
        assert_eq!(parse_mem_available_bytes("MemTotal: 100 kB\n"), None);
        assert_eq!(parse_mem_available_bytes("MemAvailable: abc kB\n"), None);
        assert_eq!(parse_mem_available_bytes("MemAvailable: 10\n"), None);
    }

    #[test]
    fn budget_switches_to_low_below_768_mib_available() {
        const MIB: u64 = 1024 * 1024;
        assert_eq!(budget_for_available(None), MemoryBudget::NORMAL);
        assert_eq!(
            budget_for_available(Some(2 * 1024 * MIB)),
            MemoryBudget::NORMAL
        );
        assert_eq!(budget_for_available(Some(768 * MIB)), MemoryBudget::NORMAL);
        assert_eq!(budget_for_available(Some(768 * MIB - 1)), MemoryBudget::LOW);
        assert_eq!(budget_for_available(Some(0)), MemoryBudget::LOW);
    }

    #[test]
    fn budgets_are_bounded_raw_cache_totals() {
        assert_eq!(MemoryBudget::NORMAL.total_bytes(), 56 * 1024 * 1024);
        assert_eq!(MemoryBudget::LOW.total_bytes(), 28 * 1024 * 1024);
    }
}
