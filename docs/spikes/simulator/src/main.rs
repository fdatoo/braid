#[cfg(all(test, feature = "tokio"))]
mod live;
mod shell;
mod sim;

fn main() {
    let seed = std::env::args()
        .nth(1)
        .unwrap_or("42".into())
        .parse()
        .unwrap();
    print!("{}", sim::run(seed, false).0);
    print!("{}", sim::run(seed, true).0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replay_includes_every_poll_and_timer_jump() {
        for crash in [false, true] {
            let trace = sim::run(42, crash).0;
            assert_eq!(trace, sim::run(42, crash).0);
            assert_ne!(trace, sim::run(43, crash).0);
        }
    }

    #[test]
    fn restart_recovers_only_committed_rows() {
        for seed in 0..32 {
            let (_, disk) = sim::run(seed, true);
            assert_eq!(disk.rows.len(), 1);
            assert_eq!(disk.delivered, 1);
            assert_eq!(disk.rows, sim::run(seed, false).1.rows[..1]);
        }
    }

    #[cfg(feature = "tokio")]
    #[test]
    fn same_shell_on_tokio() {
        let disk = live::run();
        assert_eq!(disk.delivered, 2);
        assert_eq!(disk.rows.len(), 2);
        assert_ne!(disk.rows[0], disk.rows[1]);
        assert_eq!(disk, sim::run(42, false).1);
    }
}
