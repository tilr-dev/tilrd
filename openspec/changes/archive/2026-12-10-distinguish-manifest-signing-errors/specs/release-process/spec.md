## ADDED Requirements

### Requirement: Update manifest signing reports key and tool failures separately
**ID**: release-process-update-manifest-signing-reports-key-and-tool-failures-separately

The signer SHALL distinguish an unreadable signing key from an OpenSSL executable that lacks Ed25519 signing support.

#### Scenario: An unreadable key with supported OpenSSL
- **WHEN** the selected OpenSSL supports Ed25519 signing but cannot read the key from `TILR_UPDATE_SIGNING_KEY`
- **THEN** the signer reports `signing key cannot be read:` followed by the error output from loading the key

#### Scenario: OpenSSL lacks Ed25519 signing support
- **WHEN** the selected OpenSSL cannot sign with Ed25519, including when it fails during public-key extraction
- **THEN** the signer reports that the tool cannot sign Ed25519 update manifests and includes the executable and version
