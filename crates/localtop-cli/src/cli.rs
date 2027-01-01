use clap::{Parser, Subcommand};

#[derive(Debug, Clone, Parser)]
#[command(
    name = "localtop",
    version,
    about = "Daily local AI resource control plane with fail-closed orphan MCP cleanup"
)]
pub struct Cli {
    /// Collect one snapshot and print a pasteable summary table.
    #[arg(long)]
    pub once: bool,

    /// Query LM Studio on loopback only when a recognized server listens on port 1234.
    #[arg(long)]
    pub lm_studio: bool,

    /// Collect one snapshot and print schema-versioned JSON to stdout.
    #[arg(long)]
    pub json: bool,

    /// Use deterministic mock snapshot data (CI, demos, non-GPU hosts).
    #[arg(long)]
    pub mock: bool,

    /// Live TUI refresh interval in milliseconds.
    #[arg(long, default_value_t = 1000)]
    pub interval: u64,

    /// Minimum orphan age in seconds before a process is eligible for cleanup.
    #[arg(long, default_value_t = 90)]
    pub min_age: u64,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Debug, Clone, Subcommand)]
pub enum Commands {
    /// Print one read-only line for a status bar.
    Status {
        #[arg(long,conflicts_with_all=["tmux","json"])]
        short: bool,
        #[arg(long, conflicts_with = "json")]
        tmux: bool,
        #[arg(long)]
        json: bool,
        #[arg(long)]
        mock: bool,
    },
    /// Plan or execute fail-closed cleanup of verified orphan MCP processes.
    Reap {
        /// Preview orphan candidates without terminating anything (default).
        #[arg(long)]
        dry_run: bool,

        /// Preview protected DETACHED workers (listeners, channels or reparenting). Incomplete scans stay blocked.
        #[arg(long)]
        include_detached: bool,
        /// Confirm cleanup. Required for DETACHED even with --apply. --dry-run always wins.
        #[arg(long)]
        yes: bool,
        /// Legacy confirmation for ordinary orphans only.
        /// If both --dry-run and --apply are passed, --dry-run wins.
        #[arg(long)]
        apply: bool,

        /// Minimum orphan age in seconds before a process is eligible.
        #[arg(long, default_value_t = 90)]
        min_age: u64,

        /// Use deterministic mock snapshot data (never terminates real PIDs).
        #[arg(long)]
        mock: bool,

        /// Emit ReapOutcome as JSON to stdout.
        #[arg(long)]
        json: bool,
    },
}

/// Only --yes can confirm a plan containing detached workers.
/// When both flags are passed together, `--dry-run` wins as the safer option.
pub fn effective_apply(dry_run: bool, apply: bool, yes: bool, include_detached: bool) -> bool {
    !dry_run && (yes || (apply && !include_detached))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detached_requires_yes_and_dry_run_wins() {
        for apply in [false, true] {
            assert!(!effective_apply(false, apply, false, true));
            assert!(effective_apply(false, apply, true, true));
            assert!(!effective_apply(true, apply, true, true));
        }
    }
    #[test]
    fn defaults_parse_cleanly() {
        let cli = Cli::try_parse_from(["localtop"]).unwrap();
        assert!(!cli.once);
        assert!(!cli.json);
        assert!(!cli.mock);
        assert_eq!(cli.interval, 1000);
        assert_eq!(cli.min_age, 90);
        assert!(cli.command.is_none());
    }

    #[test]
    fn top_level_flags_parse() {
        let cli = Cli::try_parse_from([
            "localtop",
            "--once",
            "--json",
            "--mock",
            "--interval",
            "500",
            "--min-age",
            "180",
        ])
        .unwrap();
        assert!(cli.once);
        assert!(cli.json);
        assert!(cli.mock);
        assert_eq!(cli.interval, 500);
        assert_eq!(cli.min_age, 180);
    }

    #[test]
    fn reap_defaults_to_dry_run() {
        let cli = Cli::try_parse_from(["localtop", "reap"]).unwrap();
        match cli.command.unwrap() {
            Commands::Status { .. } => panic!("expected reap"),
            Commands::Reap {
                dry_run,
                apply,
                yes: _,
                include_detached: _,
                min_age,
                mock,
                json,
            } => {
                assert!(!dry_run);
                assert!(!apply);
                assert_eq!(min_age, 90);
                assert!(!mock);
                assert!(!json);
                assert!(!effective_apply(dry_run, apply, false, false));
            }
        }
    }

    #[test]
    fn reap_dry_run_beats_apply() {
        let cli = Cli::try_parse_from([
            "localtop",
            "reap",
            "--dry-run",
            "--apply",
            "--min-age",
            "120",
            "--mock",
            "--json",
        ])
        .unwrap();
        match cli.command.unwrap() {
            Commands::Status { .. } => panic!("expected reap"),
            Commands::Reap {
                dry_run,
                apply,
                yes: _,
                include_detached: _,
                min_age,
                mock,
                json,
            } => {
                assert!(dry_run);
                assert!(apply);
                assert_eq!(min_age, 120);
                assert!(mock);
                assert!(json);
                assert!(!effective_apply(dry_run, apply, false, false));
            }
        }
    }

    #[test]
    fn reap_apply_without_dry_run_enables_apply() {
        assert!(effective_apply(false, true, false, false));
        assert!(!effective_apply(true, false, false, false));
        assert!(!effective_apply(false, false, false, false));
        assert!(!effective_apply(true, true, false, false));
    }
}
