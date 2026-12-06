# Contributing

Thank you for your interest in Tangram Terminal.

## Issues are welcome

Bug reports, ideas and questions are welcome as issues. Please use the templates and include the version (About
dialog or `tangram --version`), your operating system (Windows version, or Linux distribution with desktop and Wayland or X11) and, for display
problems, whether you use a remote desktop session.

Security problems do not belong in issues; see [SECURITY.md](SECURITY.md).

## Pull requests only after agreeing in an issue

Please **do not open a pull request without talking to us first**. Open an issue, describe what you would like to
change and wait for a reply. Pull requests that were not agreed on beforehand may be closed without review. This keeps
the project small and its design consistent.

## Rules for agreed changes

- On Windows run `scripts\check.ps1`; on Linux run `bash scripts/check-linux.sh` (set up with
  `scripts/linux-setup.sh`, see the README). A change to platform code should pass on both systems.
- Run these three commands before you send anything; all must pass:

  ```
  cargo fmt --all
  cargo clippy --workspace --all-targets -- -D warnings
  cargo test --workspace
  ```

- Your contribution is licensed under **GPL-3.0-or-later**, like the rest of the project (see `LICENSE`). Do not
  copy code from projects whose license does not allow this.
- Every text the user sees (interface, error messages, command line output) goes through the language catalogs in
  `crates/tangram-i18n/i18n/` and must exist in German **and** English. Do not put such text as a literal in the
  source code. Use the terms the catalogs already use.
- New dependencies need a good reason: maintained, permissively licensed, minimal features. After changing
  dependencies run `scripts\third-party.ps1` and commit the updated `THIRD-PARTY-NOTICES.md`.
- No telemetry, no hidden network access, no secrets in code, tests or logs.
- Platform specific code goes behind `cfg(windows)` / `cfg(unix)` (or `target_os = "linux"`).
- Code, identifiers, comments and commit messages are in English.
