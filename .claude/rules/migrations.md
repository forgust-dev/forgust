---
paths:
  - "crates/forgust-db/migrations/**"
---
- A schema change is a new file; never edit one that was released (one only on the current branch may still change)
- Pick a version later than main's newest and not used on any branch: `git log --all --name-only --format= -- crates/forgust-db/migrations`
- Comment a column whose meaning isn't obvious; rows that belong to something reference it `ON DELETE CASCADE`; queries that filter get an index
