## ADDED Requirements

### Requirement: Linux image build progress is visible
**ID**: release-process-linux-image-build-progress-is-visible

`scripts/linux.sh` SHALL show Docker image build progress on standard error, preserving standard output for the command run in the container.

#### Scenario: Docker emits build progress
- **WHEN** Docker emits image build progress
- **THEN** the wrapper sends the progress to standard error
- **AND** Docker build output is absent from the container command's standard output stream
