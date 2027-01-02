---
paths:
  - "web/src/pages/project/Registry.tsx"
  - "web/src/components/registry.tsx"
---
# Registries
How these pages work today, so that a change undoes nothing by mistake. It limits nothing: asked to redo one of them, start from what is asked and from the charter (`web.md`)

- An image's tag is a name (`1.3.0`, `latest`) or says its commit's sha (`e37a083f`, `main-e37a083f`, `sha-e37a083`): the server says which (`names` and `shas`, `is_sha`), a page never guesses it from the text; a chart's versions are all names. The two never stand in one group: each has its icon (`TagChip`: a tag, a commit) and a `TagChips` of its own, the names first (what a cleanup would remove is one list, image by image, in that order). An image's page has a tab for each, "Tags | SHA" (`?by=sha`), which counts those tags, and opens on Tags: a row there says a build's names, and its commit (`.sha`) among its facts; under SHA, the build's shas, the commit's title, and among its facts the most precise name it also has, if any ("1.3.0 +2"); the last pushed first in both. An image with one kind alone has no tabs. Where one tag stands for the whole image (the project's list, beside how many tags and SHAs it has; the command that pulls it; the Overview), it is the most precise name of the last build that has one, whatever was pushed by its sha since; a sha only where no build has a name
