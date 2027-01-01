use std::process::Command;

fn preview(args: &[&str]) -> Vec<u64> {
    let output = Command::new(env!("CARGO_BIN_EXE_localtop"))
        .args(args)
        .args(["--mock", "--dry-run", "--json"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["dry_run"], true);
    json["candidates"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["age_secs"].as_u64().unwrap())
        .collect()
}

#[test]
fn reap_honors_the_inclusive_age_limit_on_either_side_of_the_subcommand() {
    let all = preview(&["reap"]);
    let oldest = *all.iter().max().unwrap();
    for age in [oldest, oldest + 1] {
        let expected = all
            .iter()
            .copied()
            .filter(|n| *n >= age)
            .collect::<Vec<_>>();
        let value = age.to_string();
        assert_eq!(preview(&["reap", "--min-age", &value]), expected);
        assert_eq!(preview(&["--min-age", &value, "reap"]), expected);
    }
}
