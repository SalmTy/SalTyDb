//! NUMA topology and thread pinning.
//!
//! SalTyDB gets NUMA-local memory *implicitly*: every shard's data is built
//! and mutated only by worker threads pinned to one NUMA node, and both
//! Windows and Linux place freshly touched pages on the node of the touching
//! thread. This module only needs to know which CPUs belong to which node
//! and how to pin a thread. Unknown platforms fall back to a single node.

use std::sync::OnceLock;

/// CPUs of one NUMA node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NumaNode {
    pub id: u32,
    /// Windows processor group (0 elsewhere).
    pub group: u16,
    /// Logical CPU indexes within the group.
    pub cpus: Vec<u32>,
}

#[derive(Debug, Clone)]
pub struct Topology {
    pub nodes: Vec<NumaNode>,
}

impl Topology {
    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    /// Node for a shard: shards are spread round-robin over nodes.
    pub fn node_for_shard(&self, shard: u32) -> &NumaNode {
        &self.nodes[shard as usize % self.nodes.len()]
    }
}

fn single_node() -> Topology {
    let cpus = cores();
    Topology { nodes: vec![NumaNode { id: 0, group: 0, cpus: (0..cpus as u32).collect() }] }
}

/// The processors this process may run on, read once: on Linux the standard
/// library reads the cgroup's limits at every call, and queries ask at every
/// parallel section.
pub fn cores() -> usize {
    static CORES: OnceLock<usize> = OnceLock::new();
    *CORES.get_or_init(|| std::thread::available_parallelism().map_or(1, |n| n.get()))
}

/// The machine's NUMA topology (detected once).
pub fn topology() -> &'static Topology {
    static TOPOLOGY: OnceLock<Topology> = OnceLock::new();
    TOPOLOGY.get_or_init(|| {
        let t = detect().filter(|t| !t.nodes.is_empty() && t.nodes.iter().all(|n| !n.cpus.is_empty()));
        let t = t.unwrap_or_else(single_node);
        tracing::info!(nodes = t.nodes.len(), "NUMA topology detected");
        t
    })
}

#[cfg(windows)]
fn detect() -> Option<Topology> {
    use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows_sys::Win32::System::Threading::{GetNumaHighestNodeNumber, GetNumaNodeProcessorMaskEx};
    let mut highest: u32 = 0;
    // SAFETY: valid out pointer.
    if unsafe { GetNumaHighestNodeNumber(&mut highest) } == 0 {
        return None;
    }
    let mut nodes = Vec::new();
    for id in 0..=highest {
        let mut mask: GROUP_AFFINITY = unsafe { std::mem::zeroed() };
        // SAFETY: valid out pointer; node ids up to the highest node number.
        if unsafe { GetNumaNodeProcessorMaskEx(id as u16, &mut mask) } == 0 || mask.Mask == 0 {
            continue;
        }
        let cpus = (0..usize::BITS).filter(|b| mask.Mask & (1usize << b) != 0).collect();
        nodes.push(NumaNode { id, group: mask.Group, cpus });
    }
    Some(Topology { nodes })
}

#[cfg(target_os = "linux")]
fn detect() -> Option<Topology> {
    let mut nodes = Vec::new();
    for entry in std::fs::read_dir("/sys/devices/system/node").ok()?.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Some(id) = name.strip_prefix("node").and_then(|n| n.parse::<u32>().ok()) else { continue };
        let list = std::fs::read_to_string(entry.path().join("cpulist")).ok()?;
        let cpus = parse_cpulist(list.trim());
        if !cpus.is_empty() {
            nodes.push(NumaNode { id, group: 0, cpus });
        }
    }
    nodes.sort_by_key(|n| n.id);
    Some(Topology { nodes })
}

#[cfg(not(any(windows, target_os = "linux")))]
fn detect() -> Option<Topology> {
    None
}

/// Parses Linux cpu lists such as `0-3,8,10-11`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn parse_cpulist(s: &str) -> Vec<u32> {
    let mut out = Vec::new();
    for part in s.split(',').filter(|p| !p.is_empty()) {
        match part.split_once('-') {
            Some((a, b)) => {
                if let (Ok(a), Ok(b)) = (a.trim().parse::<u32>(), b.trim().parse::<u32>()) {
                    out.extend(a..=b);
                }
            }
            None => {
                if let Ok(c) = part.trim().parse() {
                    out.push(c);
                }
            }
        }
    }
    out
}

/// Pins the calling thread to the CPUs of a node. Best effort: returns
/// `false` when the platform refuses or is unsupported.
#[cfg(windows)]
pub fn pin_current_thread(node: &NumaNode) -> bool {
    use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadGroupAffinity};
    let mask = node.cpus.iter().filter(|c| **c < usize::BITS).fold(0usize, |m, c| m | (1usize << c));
    if mask == 0 {
        return false;
    }
    let mut aff: GROUP_AFFINITY = unsafe { std::mem::zeroed() };
    aff.Mask = mask;
    aff.Group = node.group;
    // SAFETY: pseudo-handle of the current thread, valid affinity struct.
    unsafe { SetThreadGroupAffinity(GetCurrentThread(), &aff, std::ptr::null_mut()) != 0 }
}

/// Pins the calling thread to the CPUs of a node. Best effort: returns
/// `false` when the platform refuses.
#[cfg(target_os = "linux")]
pub fn pin_current_thread(node: &NumaNode) -> bool {
    // SAFETY: cpu_set_t is plain data; sched_setaffinity on the calling thread.
    unsafe {
        let mut set: libc::cpu_set_t = std::mem::zeroed();
        for c in &node.cpus {
            libc::CPU_SET(*c as usize, &mut set);
        }
        libc::sched_setaffinity(0, std::mem::size_of::<libc::cpu_set_t>(), &set) == 0
    }
}

/// Pinning a thread is not supported here.
#[cfg(not(any(windows, target_os = "linux")))]
pub fn pin_current_thread(_node: &NumaNode) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topology_has_cpus() {
        let t = topology();
        assert!(t.node_count() >= 1);
        assert!(t.nodes.iter().all(|n| !n.cpus.is_empty()));
        assert_eq!(t.node_for_shard(0).id, t.nodes[0].id);
    }

    #[test]
    fn cpulist_parsing() {
        assert_eq!(parse_cpulist("0-3,8,10-11"), vec![0, 1, 2, 3, 8, 10, 11]);
        assert_eq!(parse_cpulist(""), Vec::<u32>::new());
    }

    #[test]
    fn pinning_does_not_fail_badly() {
        let node = topology().nodes[0].clone();
        std::thread::spawn(move || {
            let _ = pin_current_thread(&node);
        })
        .join()
        .unwrap();
    }
}
