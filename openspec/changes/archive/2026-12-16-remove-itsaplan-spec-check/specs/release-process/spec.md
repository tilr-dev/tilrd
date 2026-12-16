## REMOVED Requirements

### Requirement: Specification merge readiness diagnostics
**ID**: release-process-specification-merge-readiness-diagnostics
**Reason**: Merge diagnostics were specific to the retired authorization workflow.
**Migration**: Use wf for specification authorization and GitHub for pull request merge status.

### Requirement: Specification change authorization on main
**ID**: release-process-specification-change-authorization-on-main
**Reason**: The itsaplan service and read-only credential are retired.
**Migration**: wf checks the task permission for changes to existing requirements.
