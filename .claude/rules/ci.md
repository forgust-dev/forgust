---
paths:
  - "crates/forgust-workflows/**"
  - "crates/forgust-server/src/ci/**"
---
- Workflows do what the format reference (`crates/forgust-workflows/README.md`) says; anything it doesn't support fails with a clear error at pipeline creation, never silently
- A CI behaviour change updates the format reference and gets a note in the pull request for the docs
