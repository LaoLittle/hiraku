use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

#[cfg(any(target_os = "linux", target_os = "android"))]
pub(crate) fn available_memory_bytes() -> Option<u64> {
    let mut scratch = fs::read_to_string("/proc/meminfo").ok()?;
    let mut available = mem_available(&scratch)?;
    // The memory controller may be absent, especially on Android. Its limits
    // only constrain MemAvailable further; they are not additional capacity.
    if let Ok(groups) = fs::read_to_string("/proc/self/cgroup") {
        for line in groups.lines() {
            let mut fields = line.splitn(3, ':');
            let (Some(id), Some(controllers), Some(group)) =
                (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (root, limit, usage) = if id == "0" && controllers.is_empty() {
                ("/sys/fs/cgroup", "memory.max", "memory.current")
            } else if controllers.split(',').any(|c| c == "memory") {
                (
                    "/sys/fs/cgroup/memory",
                    "memory.limit_in_bytes",
                    "memory.usage_in_bytes",
                )
            } else {
                continue;
            };
            available =
                clamp_to_group(available, Path::new(root), group, limit, usage, &mut scratch)?;
        }
    }
    Some(available)
}

fn mem_available(meminfo: &str) -> Option<u64> {
    let value = meminfo
        .lines()
        .find_map(|s| s.strip_prefix("MemAvailable:"))?;
    let kib = value.trim_end().strip_suffix("kB")?.trim().parse::<u64>().ok()?;
    kib.checked_mul(1024)
}

fn clamp_to_group(
    mut available: u64,
    root: &Path,
    group: &str,
    limit: &str,
    usage: &str,
    scratch: &mut String,
) -> Option<u64> {
    let mut dir = root.to_owned();
    if let Ok(relative) = Path::new(group).strip_prefix("/")
        && relative
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        dir.push(relative);
    }
    // A leaf can be unlimited even though a shared ancestor is almost full.
    // Also check the mount root, which may itself be a container's cgroup.
    loop {
        if let Some(limit) = read_number(&mut dir, limit, scratch) {
            let used = read_number(&mut dir, usage, scratch)?;
            available = available.min(limit.saturating_sub(used));
        }
        if dir == root || !dir.pop() {
            break;
        }
    }
    Some(available)
}

fn read_number(dir: &mut PathBuf, name: &str, scratch: &mut String) -> Option<u64> {
    dir.push(name);
    let file = File::open(&*dir);
    dir.pop();
    scratch.clear();
    file.ok()?.read_to_string(scratch).ok()?;
    scratch.trim().parse().ok() // v2's "max" means no limit here.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kernel_headroom_is_kib_not_total_ram() {
        assert_eq!(
            mem_available("MemTotal: 99 kB\nMemAvailable:  7 kB\n"),
            Some(7168)
        );
        assert_eq!(mem_available("MemAvailable: 0 kB"), Some(0));
        assert_eq!(mem_available("MemTotal: 99 kB"), None);
    }

    #[test]
    fn applies_shared_parent_limit_and_saturates_at_zero() {
        let root = std::env::temp_dir().join(format!("hiraku-cgroup-{}", uuid::Uuid::new_v4()));
        let parent = root.join("shared");
        let leaf = parent.join("leaf");
        fs::create_dir_all(&leaf).unwrap();
        fs::write(leaf.join("memory.max"), "max\n").unwrap();
        fs::write(parent.join("memory.max"), "1000\n").unwrap();
        let headroom = |available| {
            clamp_to_group(
                available,
                &root,
                "/shared/leaf",
                "memory.max",
                "memory.current",
                &mut String::new(),
            )
        };
        fs::write(parent.join("memory.current"), "900\n").unwrap();
        assert_eq!(headroom(750), Some(100));
        assert_eq!(headroom(50), Some(50));
        fs::write(parent.join("memory.current"), "1050\n").unwrap();
        assert_eq!(headroom(750), Some(0));
        fs::remove_dir_all(root).unwrap();
    }
}
