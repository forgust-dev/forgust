# Forgust reviewer

The AI review job of Forgust, in an image of its own: `ghcr.io/forgust-dev/forgust-reviewer`. It is released with Forgust under the same version, and Forgust runs the reviewer image of its own version. When someone asks for an AI review of a merge request, Forgust runs this image as a CI job on its instance runners. The job:

1. reads the changes from the runner's clone (`git diff`), and leaves out binary, deleted, generated and lock files;
2. has [pr-agent](https://github.com/The-PR-Agent/pr-agent) review them, in its plain-diff mode, against the model endpoint the administrator set;
3. turns pr-agent's findings into `review.json`. A finding's fix is found again in the file, with the file's indentation, to become a suggested change.

The same job answers the AI commands of the Forgust bot (ADR-0032), each pr-agent's command of the same name: `/review` (as **Request AI review**), `/describe` (a title and a description, which a person applies) and `/ask <question>` (an answer, in the asker's thread).

What the model writes is advice, and whoever writes a merge request can influence it: the model reads the changes, so text in them can steer what it says (prompt injection). That is why its output is only ever text marked as automated: it approves nothing, runs no bot command, notifies nobody, and a suggested description or change is applied only by a person. A clean AI review is no sign that a merge request is safe.

Forgust then checks every comment in that report against the merge request before a bot of the project posts it: the line must be in the diff, the version must still be current, the count is capped, and repeats are skipped. Suggested changes are checked against the file. The job holds no credential of the forge beyond its job token, which can only clone, and pr-agent gets none at all.

The image is Python with pr-agent and its dependencies (pinned by hash in `requirements.txt`), `git`, the system's certificate authorities, and the `forgust-review` binary, running as user 10001. It has no entrypoint, because GitLab Runner's Docker executor runs the job's script through a shell.

The packages pr-agent installs but never runs here are removed at build time: LiteLLM's web UI, the AWS, Hugging Face, Langfuse and Anthropic libraries (LiteLLM reaches an OpenAI-compatible endpoint over HTTP), gunicorn, and Python's compiled bytecode. That brings the image from about 940 MB to about 615 MB on disk (about 140 MB to download); a job starts about 2 s slower without the bytecode.

## pr-agent's settings

They come from Forgust only:

- **Never from the repository.** pr-agent's repository settings (`.pr_agent.toml`) are turned off, as are its global and per-directory ones. A merge request could otherwise send the API key to an endpoint of its choosing.
- **The project's settings.** These are `.forgust/ai.toml` (below), read from the target branch and never from the merge request's. The job reads only Forgust's keys and sets the matching pr-agent settings itself.
- **Only what Forgust sets.** No variable of the job reaches pr-agent except those `forgust-review` sets.
- **Never in a variable:** the merge request's title and description, and the project's instructions. These are arguments of the command, which pr-agent keeps as text. Its settings library runs the directives it finds in a variable (`@format`, `@jinja`), and those could read the key. The project's language reaches pr-agent as a variable only once checked to be a single word or locale.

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
```

- **Read from the target branch**, at the merge request's base: a merge request can't change the settings it's reviewed with. A change applies to a merge request once it's merged and the merge request is rebased on it (or the target branch is merged into it).
- **Only these keys.** Others, pr-agent's own sections among them (`[openai]`, `[config]`), are left out, and the job's log names them.
- **A file that can't be read fails the job**, with the line at fault: the project's instructions are never dropped without a word. So does one larger than 32 kB.
- **Instructions are clipped** to 20,000 characters each.

This file replaces `.forgust/review.md` of Forgust 0.11, which is no longer read: its text goes in `[review] instructions`.

## Providers

| `AI_REVIEW_PROVIDER` | Talks to |
|---|---|
| `openai` | Any OpenAI-compatible `/chat/completions`: OpenAI, Ollama, vLLM, llama.cpp, LiteLLM… (through LiteLLM's `openai/`) |

## Variables

Set by Forgust:

| Variable | |
|---|---|
| `AI_REVIEW_PROVIDER` | Which provider. |
| `AI_REVIEW_BASE_URL` | The API's base, e.g. `http://vllm:8000/v1`. |
| `AI_REVIEW_MODEL` | The model's name at the endpoint. |
| `AI_REVIEW_API_KEY` | Masked; absent for an endpoint without a key. |
| `AI_REVIEW_CA_FILE` | A file of extra certificate authorities (PEM), when set. They are trusted along with the system's. |
| `AI_REVIEW_MAX_COMMENTS` | The comments Forgust will post at most. pr-agent is asked for at most that many findings. |
| `FORGUST_AI_COMMAND` | `review` (the default), `describe` or `ask`. |
| `FORGUST_AI_QUESTION` | `ask`'s question, as the person wrote it. It reaches pr-agent as one argument, never as a setting or a variable. |
| `FORGUST_REVIEW_BASE_SHA`, `FORGUST_REVIEW_HEAD_SHA` | What to review: `git diff base..head`. |
| `FORGUST_REVIEW_TARGET_SHA` | The target branch side, where `.forgust/ai.toml` is read. |
| `CI_PROJECT_DIR`, `CI_MERGE_REQUEST_TITLE`, `CI_MERGE_REQUEST_DESCRIPTION` | GitLab's predefined variables. |

Options: Forgust's **Reviewer options** (`[ai_review.options]`) become `AI_REVIEW_<NAME>`, and its secret options become masked `AI_REVIEW_<NAME>`. This version reads:

| Option | Default | |
|---|---|---|
| `CONTEXT_TOKENS` | `32768` | The model's context, in tokens. pr-agent fits the changes into it, and lists what did not fit as not reviewed. |
| `REQUEST_TIMEOUT_SECS` | pr-agent's (`120`) | Per request to the model. A local model that thinks first needs more. |
| `TEMPERATURE` | pr-agent's | |
| `EXTRA_BODY` | none | A JSON object added to each request's body, for an endpoint's own parameters. For example, `{"chat_template_kwargs": {"enable_thinking": false}}` turns off a Qwen model's thinking on vLLM, and `{"thinking_token_budget": 4000}` bounds it. |

The options of earlier versions (`MAX_DIFF_BYTES`, `MAX_REQUESTS`, `JSON_MODE`) are no longer read: pr-agent splits and clips the changes itself.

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
  "error": "only when no review could be made"
}
```

A `describe` report holds `description`, an `ask` report `answer`; their `summary` is empty and they have no comments.

## Development

From the repository's root:

```
cargo test -p forgust-reviewer
docker build -f crates/forgust-reviewer/Dockerfile -t forgust-reviewer:local .
```

The server's tests play the runner with fixture reports. One of them runs a real review, with pr-agent, on a stock GitLab Runner, against a stand-in for the model:

```
FORGUST_TEST_RUNNER=gitlab/gitlab-runner:v19.5.3 FORGUST_TEST_AI_REVIEW_IMAGE=forgust-reviewer:local \
  cargo test -p forgust-server --test m20_ai_review a_stock_runner
```

pr-agent's findings come from `src/job/testdata`, outputs of real reviews. A new pr-agent version may change what it writes: add an output of it there when it does.

### Updating pr-agent

Change its version in `requirements.in`, then pin it and its dependencies again, by hash, for every platform:

```
docker run --rm -v "$PWD/crates/forgust-reviewer:/w" -w /w python:3.12-slim sh -c \
  'pip install -q uv && uv pip compile --universal --generate-hashes --python-version 3.12 --no-header -o requirements.txt requirements.in'
```

The image's build checks that pr-agent still loads without the packages the Dockerfile removes: when a new version needs one, the build fails, and that package leaves the Dockerfile's list.

## License

[MIT](../../LICENSE). pr-agent is MIT too.
