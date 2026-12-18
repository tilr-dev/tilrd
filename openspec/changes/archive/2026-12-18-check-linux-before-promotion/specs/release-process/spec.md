## ADDED Requirements

### Requirement: Linux check before promotion
**ID**: release-process-linux-check-before-promotion
Before promoting dev to main, wf-green SHALL run the Linux gates listed in `.wf-green.yaml` on the exported candidate in the repository Dagger module on Debian 12. Any failed gate SHALL fail the command.

#### Scenario: Check an exported candidate
- **WHEN** wf-green checks a dev archive without Git metadata
- **THEN** gitleaks scans the tree before the build, while the pre-commit scan still checks HEAD history
- **AND** the command requires cargo fmt, workspace clippy on all targets with and without tilrd/failpoints, full workspace nextest with failpoints, cargo deny, the bus SDK checks against the built tilrd, and a Rust 1.99 workspace check on all targets with failpoints

#### Scenario: Warning behind a Linux condition
- **WHEN** a clippy warning is compiled only on Linux in either feature configuration
- **THEN** the command fails because both clippy passes deny warnings
