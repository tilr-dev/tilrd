## ADDED Requirements

### Requirement: Server-side CLI update uses the selected config file
**ID**: update-server-side-cli-update-uses-the-selected-config-file
When a running server has an explicit configuration file, the updater invoked by `tilr update` SHALL read that file using the server's startup working directory to resolve relative paths.

#### Scenario: Explicit config overrides the inherited setting
- **WHEN** a server starts with `--config PATH` selecting beta and its environment points `TILR_CONFIG` at a stable configuration
- **THEN** `tilr update` requests the beta release pointer
