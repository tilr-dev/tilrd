## ADDED Requirements

### Requirement: Diagnose invalid coverage run reports
**ID**: spec-coverage-diagnose-invalid-coverage-run-reports

For an existing selected run report that cannot be read or parsed, `./itests/dt coverage` SHALL report its path and reason on stderr without a traceback, exit 2, and leave both coverage files untouched. Verified by `itests/tests/test_coverage.py::CoverageRunTest::test_unreadable_run_report_fails_without_writing`.

#### Scenario: An explicit run report is malformed
- **WHEN** the report selected by `--report PATH` contains invalid JSON or lacks fields needed for coverage
- **THEN** the command exits 2 with the report path and reason on stderr without a traceback
- **AND** neither coverage file is written

#### Scenario: The local run report is unreadable or malformed
- **WHEN** no explicit report is supplied and `itests/results/latest/report.json` exists but cannot be read or parsed
- **THEN** the command exits 2 with the local report path and reason on stderr without a traceback
- **AND** neither coverage file is written
