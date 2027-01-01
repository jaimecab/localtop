mod cli;
mod output;
mod status;
mod tui;

use std::process::ExitCode;

use clap::Parser;
use localtop_core::ReapConfig;

use crate::cli::{effective_apply, Cli, Commands};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let args = Cli::parse();

    if let Some(Commands::Status {
        mock, json, tmux, ..
    }) = args.command
    {
        println!(
            "{}",
            status::render(mock || args.mock, json || args.json, tmux)
        );
        return Ok(());
    }

    if let Some(Commands::Reap {
        dry_run,
        apply,
        yes,
        include_detached,
        min_age,
        mock,
        json,
    }) = args.command
    {
        let use_mock = mock || args.mock;
        let requested_apply = effective_apply(dry_run, yes || (apply && !include_detached));
        let cfg = ReapConfig {
            min_age_secs: min_age,
            include_detached,
            apply: requested_apply && !use_mock,
            ..ReapConfig::default()
        };

        let snapshot = if use_mock {
            localtop_core::collect_mock_snapshot()
        } else {
            localtop_core::collect_with_options(&cfg, args.lm_studio)
        };

        let outcome = if use_mock {
            if requested_apply {
                eprintln!("note: --mock never terminates real processes; running in dry-run mode.");
            }
            localtop_core::plan_reap(&snapshot, &cfg)
        } else {
            localtop_core::execute_reap(&snapshot, &cfg)
        };

        if json {
            println!("{}", serde_json::to_string_pretty(&outcome)?);
        } else {
            print!("{}", output::render_reap_table(&outcome));
        }
        return Ok(());
    }

    let cfg = ReapConfig {
        min_age_secs: args.min_age,
        ..ReapConfig::default()
    };

    if args.json {
        let snapshot = if args.mock {
            localtop_core::collect_mock_snapshot()
        } else {
            localtop_core::collect_with_options(&cfg, args.lm_studio)
        };
        println!("{}", serde_json::to_string_pretty(&snapshot)?);
        return Ok(());
    }

    if args.once {
        let snapshot = if args.mock {
            localtop_core::collect_mock_snapshot()
        } else {
            localtop_core::collect_with_options(&cfg, args.lm_studio)
        };
        print!("{}", output::render_once_table(&snapshot));
        return Ok(());
    }

    tui::run_tui(args.mock, args.interval, args.min_age, args.lm_studio)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
