## Why

Pull requests into dev do not run the Linux suite in GitHub Actions. Promotion needs a reproducible check of the exported candidate.

## What Changes

- Declare the wf-green command and Linux gates in the repository root.
- Run the checks through the existing Dagger module and test Linux-only lint failures.

## Impact

The release-process capability gains a promotion check. Existing GitHub workflows and pre-commit history scans keep their coverage.
