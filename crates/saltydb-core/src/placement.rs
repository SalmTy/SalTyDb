//! Cube-to-shard placement.
//!
//! Whole cubes are placed, never split. Cubes that depend on each other
//! (rules reading across cubes, process data flows) are kept in the same
//! shard when they fit. When a dependency component exceeds a shard's
//! capacity (typical: a central reporting cube connects every cube), it is
//! partitioned with a min-cut heuristic so that the parts fit and as little
//! cross-cube cell traffic as possible crosses shard boundaries. Parts are
//! then packed into shards, largest first, balancing load.

/// A cube to place. `weight` approximates its memory footprint.
#[derive(Debug, Clone)]
pub struct PlacementCube {
    pub name: String,
    pub weight: u64,
}

/// A dependency between two cubes (indexes into the cube list); `weight`
/// approximates how many cell reads/writes cross it.
#[derive(Debug, Clone, Copy)]
pub struct Dependency {
    pub a: usize,
    pub b: usize,
    pub weight: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Plan {
    /// Shard of each cube.
    pub shard_of: Vec<u32>,
    /// Total weight of dependencies that cross shard boundaries.
    pub cut_weight: u64,
    /// Total cube weight per shard.
    pub loads: Vec<u64>,
}

/// Plans a placement of `cubes` into `shards` shards. `capacity` is the
/// maximum weight a shard should hold (best effort: when nothing fits, the
/// least loaded shard is overcommitted).
pub fn plan(cubes: &[PlacementCube], deps: &[Dependency], shards: u32, capacity: Option<u64>) -> Plan {
    let shards = shards.max(1) as usize;
    let n = cubes.len();
    let mut adj: Vec<Vec<(usize, u64)>> = vec![Vec::new(); n];
    for d in deps {
        if d.a != d.b && d.a < n && d.b < n && d.weight > 0 {
            adj[d.a].push((d.b, d.weight));
            adj[d.b].push((d.a, d.weight));
        }
    }
    // 1. Connected components.
    let mut comp = vec![usize::MAX; n];
    let mut components: Vec<Vec<usize>> = Vec::new();
    for start in 0..n {
        if comp[start] != usize::MAX {
            continue;
        }
        let id = components.len();
        let mut members = vec![start];
        comp[start] = id;
        let mut i = 0;
        while i < members.len() {
            for &(m, _) in &adj[members[i]] {
                if comp[m] == usize::MAX {
                    comp[m] = id;
                    members.push(m);
                }
            }
            i += 1;
        }
        members.sort_unstable();
        components.push(members);
    }
    // 2. Split components that exceed the capacity.
    let weight = |set: &[usize]| set.iter().map(|&c| cubes[c].weight).sum::<u64>();
    let mut groups: Vec<Vec<usize>> = Vec::new();
    for c in components {
        let total = weight(&c);
        match capacity {
            Some(cap) if total > cap && c.len() > 1 => groups.extend(partition(&c, cubes, &adj, cap)),
            _ => groups.push(c),
        }
    }
    // 3. Pack groups into shards: largest first, best fit by load.
    groups.sort_by(|a, b| weight(b).cmp(&weight(a)).then(a.cmp(b)));
    let mut loads = vec![0u64; shards];
    let mut shard_of = vec![0u32; n];
    for g in &groups {
        let w = weight(g);
        let fits = |s: usize| capacity.is_none_or(|cap| loads[s] + w <= cap);
        let target = (0..shards)
            .filter(|s| fits(*s))
            .min_by_key(|s| (loads[*s], *s))
            .unwrap_or_else(|| (0..shards).min_by_key(|s| (loads[*s], *s)).unwrap());
        loads[target] += w;
        for &c in g {
            shard_of[c] = target as u32;
        }
    }
    let cut_weight = deps
        .iter()
        .filter(|d| d.a < n && d.b < n && d.a != d.b && shard_of[d.a] != shard_of[d.b])
        .map(|d| d.weight)
        .sum();
    Plan { shard_of, cut_weight, loads }
}

/// Splits one component into parts of at most `cap` weight (where
/// possible), minimizing the weight of edges between parts: greedy graph
/// growing followed by Fiduccia-Mattheyses style refinement.
fn partition(members: &[usize], cubes: &[PlacementCube], adj: &[Vec<(usize, u64)>], cap: u64) -> Vec<Vec<usize>> {
    let total: u64 = members.iter().map(|&c| cubes[c].weight).sum();
    let k = total.div_ceil(cap.max(1)).max(2) as usize;
    let target = total.div_ceil(k as u64);
    let mut part: std::collections::HashMap<usize, usize> = std::collections::HashMap::new();
    let mut part_weight = vec![0u64; k];
    let mut unassigned: Vec<usize> = members.to_vec();
    for p in 0..k {
        if unassigned.is_empty() {
            break;
        }
        // Seed: the heaviest remaining cube.
        let seed_pos = (0..unassigned.len())
            .max_by_key(|&i| (cubes[unassigned[i]].weight, std::cmp::Reverse(unassigned[i])))
            .unwrap();
        let seed = unassigned.swap_remove(seed_pos);
        part.insert(seed, p);
        part_weight[p] += cubes[seed].weight;
        if p == k - 1 {
            // Last part takes everything left.
            for c in unassigned.drain(..) {
                part.insert(c, p);
                part_weight[p] += cubes[c].weight;
            }
            break;
        }
        loop {
            // Grow by the unassigned cube most strongly connected to this part.
            let best = unassigned
                .iter()
                .enumerate()
                .filter(|(_, &c)| part_weight[p] + cubes[c].weight <= target.max(cubes[c].weight))
                .map(|(i, &c)| {
                    let gain: u64 = adj[c].iter().filter(|(m, _)| part.get(m) == Some(&p)).map(|(_, w)| *w).sum();
                    (gain, std::cmp::Reverse(c), i)
                })
                .filter(|(gain, _, _)| *gain > 0)
                .max();
            match best {
                Some((_, _, i)) => {
                    let c = unassigned.swap_remove(i);
                    part.insert(c, p);
                    part_weight[p] += cubes[c].weight;
                }
                None => break,
            }
        }
    }
    // Refinement: move single cubes when that lowers the cut and keeps the
    // capacity.
    for _ in 0..16 {
        let mut improved = false;
        let mut order: Vec<usize> = members.to_vec();
        order.sort_unstable();
        for &c in &order {
            let from = part[&c];
            let mut conn = vec![0u64; k];
            for &(m, w) in &adj[c] {
                if let Some(&pm) = part.get(&m) {
                    conn[pm] += w;
                }
            }
            let best = (0..k)
                .filter(|&to| to != from && part_weight[to] + cubes[c].weight <= cap)
                .max_by_key(|&to| (conn[to], std::cmp::Reverse(to)));
            if let Some(to) = best {
                if conn[to] > conn[from] {
                    part.insert(c, to);
                    part_weight[from] -= cubes[c].weight;
                    part_weight[to] += cubes[c].weight;
                    improved = true;
                }
            }
        }
        if !improved {
            break;
        }
    }
    let mut out = vec![Vec::new(); k];
    for &c in members {
        out[part[&c]].push(c);
    }
    out.retain(|p| !p.is_empty());
    out
}

/// Shard for a newly created cube: the least loaded one (ties: lowest id).
pub fn least_loaded(loads: &[u64]) -> u32 {
    (0..loads.len()).min_by_key(|s| (loads[*s], *s)).unwrap_or(0) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cubes(ws: &[u64]) -> Vec<PlacementCube> {
        ws.iter().enumerate().map(|(i, w)| PlacementCube { name: format!("c{i}"), weight: *w }).collect()
    }

    fn dep(a: usize, b: usize, w: u64) -> Dependency {
        Dependency { a, b, weight: w }
    }

    #[test]
    fn independent_cubes_balance_by_weight() {
        let p = plan(&cubes(&[50, 40, 30, 20, 10]), &[], 2, None);
        assert_eq!(p.loads.iter().sum::<u64>(), 150);
        assert!(p.loads.iter().all(|l| (70..=80).contains(l)), "{:?}", p.loads);
        assert_eq!(p.cut_weight, 0);
    }

    #[test]
    fn dependent_cubes_stay_together() {
        // {0,1} and {2,3} are dependency groups.
        let p = plan(&cubes(&[10, 10, 10, 10]), &[dep(0, 1, 5), dep(2, 3, 5)], 2, Some(100));
        assert_eq!(p.shard_of[0], p.shard_of[1]);
        assert_eq!(p.shard_of[2], p.shard_of[3]);
        assert_ne!(p.shard_of[0], p.shard_of[2]);
        assert_eq!(p.cut_weight, 0);
    }

    #[test]
    fn oversized_component_is_cut_at_the_lightest_edges() {
        // Two tightly coupled groups A={0,1,2}, B={3,4,5} plus a central
        // reporting cube 6 that reads a little from every cube.
        let cs = cubes(&[30, 30, 30, 30, 30, 30, 10]);
        let mut deps =
            vec![dep(0, 1, 100), dep(1, 2, 100), dep(0, 2, 100), dep(3, 4, 100), dep(4, 5, 100), dep(3, 5, 100)];
        for c in 0..6 {
            deps.push(dep(6, c, 1));
        }
        let p = plan(&cs, &deps, 2, Some(110));
        let a = p.shard_of[0];
        assert!(p.shard_of[1] == a && p.shard_of[2] == a, "{:?}", p.shard_of);
        let b = p.shard_of[3];
        assert!(p.shard_of[4] == b && p.shard_of[5] == b, "{:?}", p.shard_of);
        assert_ne!(a, b);
        assert!(p.cut_weight <= 3, "only light reporting edges are cut: {}", p.cut_weight);
        assert!(p.loads.iter().all(|l| *l <= 110), "{:?}", p.loads);
    }

    #[test]
    fn overcommits_when_nothing_fits() {
        let p = plan(&cubes(&[500, 10]), &[], 2, Some(100));
        assert_ne!(p.shard_of[0], p.shard_of[1]);
        assert_eq!(least_loaded(&p.loads), p.shard_of[1]);
    }

    #[test]
    fn deterministic() {
        let cs = cubes(&[5, 9, 3, 7, 7, 1]);
        let deps = [dep(0, 3, 2), dep(1, 4, 9), dep(2, 5, 1), dep(3, 4, 1)];
        assert_eq!(plan(&cs, &deps, 3, Some(15)), plan(&cs, &deps, 3, Some(15)));
    }
}
