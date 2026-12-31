//! How much memory page processes use.

/// Adds up the memory of this program's child processes, counting pages shared
/// between several processes only once.
#[cfg(target_os = "linux")]
pub fn of_child_processes() -> Option<u64> {
    let own_id = std::process::id().to_string();
    let mut total = 0;
    for entry in std::fs::read_dir("/proc").ok()?.flatten() {
        let path = entry.path();
        let Ok(stat) = std::fs::read_to_string(path.join("stat")) else {
            continue;
        };
        // The second field is the program's name in brackets and may contain
        // anything, so count from the last closing bracket.
        let parent = stat
            .rsplit_once(')')
            .and_then(|(_, rest)| rest.split_whitespace().nth(1));
        if parent != Some(own_id.as_str()) {
            continue;
        }
        if let Ok(rollup) = std::fs::read_to_string(path.join("smaps_rollup")) {
            total += rollup
                .lines()
                .find_map(|line| line.strip_prefix("Pss:"))
                .and_then(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
                .unwrap_or(0)
                * 1024;
        }
    }
    Some(total)
}

#[cfg(not(target_os = "linux"))]
pub fn of_child_processes() -> Option<u64> {
    None
}
