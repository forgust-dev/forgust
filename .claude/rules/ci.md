---
paths:
  - "crates/forgust-ci-config/**"
  - "crates/forgust-server/src/ci/**"
---
- Behave as GitLab does within a documented subset; anything outside it fails with a clear error at pipeline creation, never silently
- A CI behaviour change gets a case in `ci-conformance/cases/` and a note in the pull request for the CI compatibility guide
