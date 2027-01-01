# Forgust reviewer

The AI review job of Forgust, in an image of its own: `ghcr.io/forgust-dev/forgust-reviewer`. It is released with Forgust under the same version, and Forgust runs the reviewer image of its own version. When someone asks for an AI review of a merge request, Forgust runs this image as a CI job on its instance runners. The job:

1. reads the changes from the runner's clone (`git diff`), and leaves out binary, deleted, generated and lock files;
2. asks the model endpoint the administrator set to review them, with [pr-agent](https://github.com/The-PR-Agent/pr-agent)'s prompts (below);
3. reads the model's answer as pr-agent does, and turns its findings into `review.json`. A finding's fix is found again in the file, with the file's indentation, to become a suggested change.

The same job answers the AI commands of the Forgust bot (ADR-0032), each with pr-agent's prompt for its command of the same name: `/review`, `/describe` (a title and a description, which a person applies with **Apply description** under it), `/labels` (those of the project's labels that fit, put on with **Apply labels**) and `/ask <question>` (an answer, in the asker's thread). The AI marks the comment that asked 👀 while it is at work, and when it posts nothing, says so in that comment's thread, with a link to its job.

What the model writes is advice, and whoever writes a merge request can influence it: the model reads the changes, so text in them can steer what it says (prompt injection). That is why its output is only ever text marked as automated: it approves nothing, runs no bot command, notifies nobody, and a suggested description or change is applied only by a person, unless the project chose to have descriptions and labels applied without one (below). A clean AI review is no sign that a merge request is safe.

A project can have `/describe`, `/labels` and `/review` run by themselves when a merge request is opened ready or made ready (its settings, **AI review**): once per merge request, in the name of who opened it, and without a word when there is nothing to post. It can have those suggestions applied then, without a person, which the activity says in a line instead of a comment: labels are added, a description goes under what the author wrote. One that would close an issue the author did not name is left to a person, and so is one whose merge request was edited meanwhile. When files, or the hunks that only delete lines, were left out for lack of room in the model's context, they are suggested instead, and the comment says how many files were read.

Forgust then checks every comment in that report against the merge request before a bot of the project posts it: the line must be in the diff, the version must still be current, the count is capped, and repeats are skipped. Suggested changes are checked against the file. The job holds no credential of the forge beyond its job token, which can only clone, and the model gets none at all.

The image is Alpine, `git`, the system's certificate authorities and the `forgust-review` binary, running as user 10001: about 30 MB on disk (15 MB to download). It has no entrypoint: the job's script runs through its shell.

## pr-agent's prompts

The model is asked with pr-agent's prompts for `/review`, `/describe`, `/labels` (its `generate_labels`) and `/ask`, its files as it ships them, in [`prompts/`](prompts) (pr-agent 0.51.0, MIT: [`prompts/LICENSE`](prompts/LICENSE)). They are built into the binary and rendered with the template settings pr-agent uses and the variables it gives them when it reviews a plain diff, and its defaults where `.forgust/ai.toml` sets nothing. What pr-agent fills from a forge (tickets, commit messages, earlier findings, CI artifacts) is left empty.

Around them, the job does a simpler version of what pr-agent does:

- **The changes** are shown in pr-agent's format: a review's with the new file's line numbers (`__new hunk__`, `__old hunk__`). Hunks have git's three lines of context, not pr-agent's eight before and four after: the server takes a comment only on a line of its own diff, which has three.
- **The model's context** (`CONTEXT_TOKENS`, below) holds the prompt, an eighth for the answer (at least 1,500 tokens), and the changes, estimated at three characters a token (pr-agent counts with a tokenizer). When not all files fit, hunks that only delete lines are dropped, as pr-agent does, and code goes first, then tests, data, and documentation last; those past the context are listed to the model as left out, and in the report as not reviewed. The model is also told of the files it is shown nothing of (deleted, moved, binary, generated), so that a description can say them. A review or a description that does not fit can take several requests (`MAX_REQUESTS`, below), each on a part of the files, four at a time. Each part of a review names the files the others have. Reviews are merged as pr-agent merges them: what any part found, and the most cautious of their judgements. A description has each part's files described, then its title and summary written from that (pr-agent's large pull requests). The files of a request that fails are reported as not reviewed, and the next `/review` covers them again.
- **The answer** is YAML, read with pr-agent's repairs for what models break (a fence or prose around it, a value without `|`, code indented less than its block, diff markers, tabs). Its first repair skips a key with nothing after it, whose list would otherwise become text. An answer that still can't be read is asked for once more; an endpoint's error or a timeout is not, but for a busy one (429 or 503), asked again twice, after the time it says (a minute at most).
- **The language** of `.forgust/ai.toml` is asked for in pr-agent's words.

Nothing else of pr-agent runs: none of its settings, and nothing from the repository. What the author wrote (the title, the description, the question) and the project's instructions are values of the prompt, never part of its template.

## The project's settings: `.forgust/ai.toml`

One file for the AI commands, on the target branch:

```toml
language = "fr-FR"       # what the AI writes in: a locale or a language's name

[review]
instructions = """
Check error handling. Library crates use thiserror, never anyhow.
"""
effort = true            # the summary's parts, each pr-agent's default when unset:
tests = true             #   estimated effort, tests, security concerns (on)
security = true
risk = false             #   a risk level (off)

[describe]
instructions = "Name the ticket when the branch does."
diagram = true           # a diagram of the changes

[ask]
instructions = "Answer briefly."

[labels]
instructions = "At most three."
```

- **Read from the target branch**, at the merge request's base: a merge request can't change the settings it's reviewed with. A change applies to a merge request once it's merged and the merge request is rebased on it (or the target branch is merged into it).
- **Only these keys.** Others (pr-agent's own sections, such as `[openai]` or `[config]`) are left out, and the job's log names them.
- **A file that can't be read fails the job**, with the line at fault: the project's instructions are never dropped without a word. So does one larger than 32 kB.
- **Instructions are clipped** to 20,000 characters each.

This file replaces `.forgust/review.md` of Forgust 0.11, which is no longer read: its text goes in `[review] instructions`.

## Providers

| `AI_REVIEW_PROVIDER` | Talks to |
|---|---|
| `openai` | Any OpenAI-compatible `/chat/completions`: OpenAI, Ollama, vLLM, llama.cpp, LiteLLM… |

## Variables

Set by Forgust:

| Variable | |
|---|---|
| `AI_REVIEW_PROVIDER` | Which provider. |
| `AI_REVIEW_BASE_URL` | The API's base, e.g. `http://vllm:8000/v1`. |
| `AI_REVIEW_MODEL` | The model's name at the endpoint. |
| `AI_REVIEW_API_KEY` | Masked; absent for an endpoint without a key. |
| `AI_REVIEW_CA_FILE` | A file of extra certificate authorities (PEM), when set. They are trusted along with the system's. |
| `AI_REVIEW_MAX_COMMENTS` | The comments Forgust will post at most. The model is asked for at most that many findings. |
| `FORGUST_AI_COMMAND` | `review` (the default), `describe`, `labels` or `ask`. |
| `FORGUST_AI_QUESTION` | `ask`'s question, as the person wrote it. |
| `FORGUST_AI_LABELS` | `labels`' choices, a JSON list of `{ "name", "description" }`: the project's labels, but those that ask for a backport. |
| `FORGUST_REVIEW_BASE_SHA`, `FORGUST_REVIEW_HEAD_SHA` | What to review: `git diff base..head`. |
| `FORGUST_REVIEW_TARGET_SHA` | The target branch side, where `.forgust/ai.toml` is read. |
| `CI_PROJECT_DIR`, `CI_MERGE_REQUEST_TITLE`, `CI_MERGE_REQUEST_DESCRIPTION`, `CI_MERGE_REQUEST_SOURCE_BRANCH_NAME` | GitLab's predefined variables. |

Options: Forgust's **Reviewer options** (`[ai_review.options]`) become `AI_REVIEW_<NAME>`, and its secret options become masked `AI_REVIEW_<NAME>`. This version reads:

| Option | Default | |
|---|---|---|
| `CONTEXT_TOKENS` | `32768` | The model's context, in tokens. The changes are fitted into it, and what did not fit is listed as not reviewed. |
| `MAX_REQUESTS` | `1` | The requests one review or description may take (1–32) when the changes do not fit in `CONTEXT_TOKENS`. Each uses more of the model's allowance. A description takes one more, for its title and summary. `/labels` and `/ask` are always one request. |
| `REQUEST_TIMEOUT_SECS` | `600` | Per request to the model. |
| `TEMPERATURE` | the endpoint's | pr-agent asks for `0.2`. Some models (OpenAI's reasoning models) take only their own. |
| `EXTRA_BODY` | none | A JSON object added to each request's body, for an endpoint's own parameters. For example, `{"chat_template_kwargs": {"enable_thinking": false}}` turns off a Qwen model's thinking on vLLM, and `{"thinking_token_budget": 4000}` bounds it. |

The options of earlier versions (`MAX_DIFF_BYTES`, `JSON_MODE`) are no longer read: the changes are fitted into `CONTEXT_TOKENS`, and the prompts ask for YAML. The job's log names the options it does not read.

## The report: `review.json`

The job uploads it as `artifacts:reports:ai_review`, also when the review fails. The process then exits non-zero. It is a contract between the server and the image of the same version only (`src/report.rs`, which the server reads through this crate without its `job` feature). Images other than this one are not supported.

```json
{
  "version": 1,
  "base_sha": "…",
  "head_sha": "…",
  "model": "qwen3.5-9b",
  "summary": "Markdown",
  "comments": [
    {
      "path": "shop/paging.py",
      "new_line": 5,
      "body": "Markdown",
      "suggestion": { "from_line": 5, "to_line": 5, "original": "    start = number * size", "code": "    start = (number - 1) * size" }
    }
  ],
  "skipped": [{ "path": "Cargo.lock", "reason": "generated or a lock file" }],
  "description": { "title": "describe only", "body": "Markdown" },
  "answer": "ask only: Markdown",
  "labels": ["labels only: names, none when none fits"],
  "error": "only when no review could be made"
}
```

A `describe` report holds `description`, an `ask` report `answer`, a `labels` report `labels`; their `summary` is empty and they have no comments.

## Development

From the repository's root:

```
cargo test -p forgust-reviewer
docker build -f crates/forgust-reviewer/Dockerfile -t forgust-reviewer:local .
```

The server's tests play the runner with fixture reports. One of them runs a real review on the Forgust runner's Docker executor, against a stand-in for the model:

```
FORGUST_TEST_DOCKER=1 FORGUST_TEST_AI_REVIEW_IMAGE=forgust-reviewer:local \
  cargo test -p forgust-server --test m20_ai_review a_real_runner
```

`src/job/testdata` holds the outputs of real reviews (pr-agent's JSON, which the job writes too), which the tests turn into reports.

### Updating pr-agent's prompts

Copy its `pr_reviewer_prompts.toml`, `pr_description_prompts.toml`, `pr_questions_prompts.toml`, `pr_custom_labels.toml` and `prompt_fragments.toml` (`pr_agent/settings/` in its source or its wheel) into `prompts/`, with its `LICENSE`, and change the version above. The tests render every prompt with every setting: a new variable fails them, and goes in `src/job/prompt.rs` with pr-agent's value for it (`self.vars` in `pr_agent/commands/`). A change to what the model is asked to answer goes in `src/job/convert.rs`.

## License

[MIT](../../LICENSE). pr-agent's prompts are MIT too ([`prompts/LICENSE`](prompts/LICENSE)).
