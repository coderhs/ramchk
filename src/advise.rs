//! Turning a snapshot into "quit these to get X back" advice.

use crate::collect::{AppGroup, Safety, Snapshot};

/// Apps worth quitting, safest first and biggest first within each tier.
/// Tiny things are left out: quitting them won't change anything.
pub fn candidates(snap: &Snapshot) -> Vec<&AppGroup> {
    const MIN: u64 = 50 * 1024 * 1024;
    let mut c: Vec<&AppGroup> = snap
        .groups
        .iter()
        .filter(|g| g.safety.killable() && g.killable_mem() >= MIN)
        .collect();
    c.sort_by(|a, b| a.safety.cmp(&b.safety).then(b.killable_mem().cmp(&a.killable_mem())));
    c
}

pub struct Plan<'a> {
    pub picks: Vec<&'a AppGroup>,
    pub freed: u64,
    pub reached: bool,
}

/// Fewest apps to quit to free at least `target` bytes. Uses only "safe" apps
/// when possible and adds "caution" ones only if needed.
pub fn plan(snap: &Snapshot, target: u64) -> Plan<'_> {
    let cands = candidates(snap);
    let mut picks = Vec::new();
    let mut freed = 0;

    for tier in [Safety::Safe, Safety::Caution] {
        for g in cands.iter().filter(|g| g.safety == tier) {
            if freed >= target {
                break;
            }
            freed += g.killable_mem();
            picks.push(*g);
        }
    }
    // Biggest-first can overshoot: drop picks that aren't needed after all.
    let mut i = picks.len();
    while i > 0 {
        i -= 1;
        let m = picks[i].killable_mem();
        if freed - m >= target {
            freed -= m;
            picks.remove(i);
        }
    }
    Plan { reached: freed >= target, picks, freed }
}

pub fn fmt_bytes(b: u64) -> String {
    const K: f64 = 1024.0;
    let b = b as f64;
    if b >= K * K * K {
        format!("{:.1} GB", b / (K * K * K))
    } else if b >= K * K {
        format!("{:.0} MB", b / (K * K))
    } else if b >= K {
        format!("{:.0} KB", b / K)
    } else {
        format!("{b:.0} B")
    }
}

/// Parses "4G", "4GB", "512m", "1.5 gb", or a plain number of bytes.
pub fn parse_size(s: &str) -> Result<u64, String> {
    let s = s.trim().to_ascii_lowercase();
    let s = s.trim_end_matches('b').trim_end_matches('i');
    let (num, mult) = match s.chars().last() {
        Some('k') => (&s[..s.len() - 1], 1u64 << 10),
        Some('m') => (&s[..s.len() - 1], 1 << 20),
        Some('g') => (&s[..s.len() - 1], 1 << 30),
        Some('t') => (&s[..s.len() - 1], 1 << 40),
        _ => (s, 1),
    };
    let n: f64 = num.trim().parse().map_err(|_| format!("can't parse size '{s}', try 4G or 500M"))?;
    if n <= 0.0 {
        return Err("size must be positive".into());
    }
    Ok((n * mult as f64) as u64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::Proc;

    fn group(name: &str, gb: u64, safety: Safety) -> AppGroup {
        let mem = gb << 30;
        AppGroup {
            key: name.into(),
            name: name.into(),
            procs: vec![Proc { pid: 100, name: name.into(), cmd: Vec::new(), mem, cpu: 0.0, own: true }],
            mem,
            cpu: 0.0,
            safety,
            reason: "",
        }
    }

    fn snap(groups: Vec<AppGroup>) -> Snapshot {
        Snapshot { total: 16 << 30, used: 0, available: 0, swap_total: 0, swap_used: 0, groups }
    }

    #[test]
    fn sizes() {
        assert_eq!(parse_size("4G").unwrap(), 4 << 30);
        assert_eq!(parse_size("512mb").unwrap(), 512 << 20);
        assert_eq!(parse_size("1.5 GiB").unwrap(), 3 << 29);
        assert!(parse_size("lots").is_err());
    }

    #[test]
    fn plan_prefers_safe_and_trims() {
        let s = snap(vec![
            group("chrome", 4, Safety::Safe),
            group("slack", 1, Safety::Safe),
            group("node", 6, Safety::Caution),
            group("kernel", 8, Safety::System),
        ]);
        let p = plan(&s, 3 << 30);
        assert_eq!(p.picks.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["chrome"]);

        let p = plan(&s, 7 << 30);
        assert!(p.reached);
        assert!(p.picks.iter().all(|g| g.safety != Safety::System));
        // chrome(4)+slack(1) isn't enough, so node is added; then slack is redundant.
        assert_eq!(p.picks.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["chrome", "node"]);

        assert!(!plan(&s, 100 << 30).reached);
    }
}
