# Security policy

Security fixes target the latest stable release and main.

Use [GitHub private vulnerability reporting](https://github.com/jaimecab/localtop/security/advisories/new) for suspected unsafe termination, disclosure of sensitive data or installer vulnerabilities. Include the version, platform, expected behavior and a minimal synthetic reproduction. Remove paths, credentials, command arguments, prompts and identifying data. Avoid posting live snapshots in public issues.

Review `localtop reap --dry-run` before any live action. PID checks reduce reuse risk but macOS still has a window between verification and signaling. Never run as an administrator solely to bypass an access denial.

The installers check SHA-256 against the manifest in the same GitHub release. This detects download corruption. Anyone controlling the release could replace both files.
