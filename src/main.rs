mod advise;
mod collect;
mod ui;

use std::time::Duration;

use clap::{Parser, Subcommand};

use advise::{fmt_bytes, parse_size};
use collect::{Collector, Snapshot};

/// See which apps are eating your RAM and what to quit to get it back.
///
/// Run with no arguments for the interactive view.
#[derive(Parser)]
#[command(name = "ramchk", version)]
struct Cli {
    /// Show individual processes instead of grouping them by app
    #[arg(long, global = true)]
    flat: bool,

    #[command(subcommand)]
    cmd: Option<Cmd>,
}

#[derive(Subcommand)]
enum Cmd {
    /// Print the biggest memory users and exit
    Top {
        /// How many apps to show
        #[arg(short, default_value_t = 15)]
        n: usize,
    },
    /// Suggest the fewest apps to quit to free SIZE (e.g. 4G, 500M)
    Free {
        #[arg(value_parser = parse_size)]
        size: u64,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    let mut col = Collector::new(!cli.flat);
    match cli.cmd {
        None => ui::run(col),
        Some(Cmd::Top { n }) => {
            let snap = sample(&mut col);
            print_header(&snap);
            print_top(&snap, n);
            Ok(())
        }
        Some(Cmd::Free { size }) => {
            let snap = sample(&mut col);
            print_header(&snap);
            print_plan(&snap, size);
            Ok(())
        }
    }
}

/// CPU usage needs two samples a short interval apart.
fn sample(col: &mut Collector) -> Snapshot {
    col.refresh();
    std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(Duration::from_millis(250)));
    col.refresh()
}

fn print_header(s: &Snapshot) {
    let pct = s.used as f64 / s.total.max(1) as f64 * 100.0;
    println!(
        "RAM  {} / {} used ({pct:.0}%), {} available",
        fmt_bytes(s.used),
        fmt_bytes(s.total),
        fmt_bytes(s.available)
    );
    if s.swap_total > 0 {
        println!("Swap {} / {} used", fmt_bytes(s.swap_used), fmt_bytes(s.swap_total));
    }
    println!();
}

fn print_top(s: &Snapshot, n: usize) {
    println!("{:<32} {:>5} {:>9} {:>6} {:>7}  {}", "APP", "PROCS", "MEMORY", "%RAM", "CPU%", "KILL?");
    for g in s.groups.iter().take(n) {
        println!(
            "{:<32} {:>5} {:>9} {:>5.1}% {:>6.1}%  {}",
            truncate(&g.name, 32),
            g.procs.len(),
            fmt_bytes(g.mem),
            g.mem as f64 / s.total.max(1) as f64 * 100.0,
            g.cpu,
            g.safety.label()
        );
    }
}

fn print_plan(s: &Snapshot, target: u64) {
    let p = advise::plan(s, target);
    if p.picks.is_empty() {
        println!("Nothing safe to quit right now.");
        return;
    }
    println!("To free {}, quit:", fmt_bytes(target));
    let mut avail = s.available;
    for (i, g) in p.picks.iter().enumerate() {
        avail += g.killable_mem();
        println!(
            "  {}. {:<30} {:>9}  [{}]  -> {} available",
            i + 1,
            truncate(&g.name, 30),
            fmt_bytes(g.killable_mem()),
            g.safety.label(),
            fmt_bytes(avail)
        );
        println!("     {}", g.reason);
    }
    println!();
    if p.reached {
        println!("Total: ~{} freed. Run `ramchk` to quit them interactively.", fmt_bytes(p.freed));
    } else {
        println!(
            "Only ~{} can be freed by quitting your own apps. The rest is the OS and system services.",
            fmt_bytes(p.freed)
        );
    }
}

pub fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut t: String = s.chars().take(max.saturating_sub(1)).collect();
        t.push('…');
        t
    }
}
