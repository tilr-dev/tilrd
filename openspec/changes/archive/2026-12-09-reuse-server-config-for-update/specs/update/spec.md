## ADDED Requirements

### Requirement: Server-side CLI update uses the selected config file
**ID**: update-server-side-cli-update-uses-the-selected-config-file
When a running server has an explicit configuration file, its own `update` command SHALL read that file, resolved against the server's startup working directory: `tilr update` (`ExecStart` with `server_command`), the bus `server.update`, and the bus `server.command` with argv `update`. Other commands do not receive it.

#### Scenario: Explicit config overrides the inherited setting
- **WHEN** a server starts with `--config PATH` selecting beta and its environment points `TILR_CONFIG` at a stable configuration
- **THEN** `tilr update` requests the beta release pointer

#### Scenario: The bus server.command update reads the explicit config
- **WHEN** a server starts with `--config PATH` selecting beta and its environment points `TILR_CONFIG` at a stable configuration
- **AND** the owner calls `server.command` on the Unix socket with argv `update`
- **THEN** the update requests the beta release pointer

**Verified by**: `local::server_update_uses_the_server_config_path`, `bus_terminal::services::server_command_update_uses_the_server_config_path`.
