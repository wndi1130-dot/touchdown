# The ref in your coding agent

`touchdown ref` runs your project's tests and says whether the last changes broke them or they failed before. When it cannot tell, it says so. [How it decides](guide.md#the-ref). It needs no model, no key and no account. With these recipes your agent runs it by itself.

You need macOS or Linux, git, and Node.js with `npx`. The first run downloads Touchdown from npm.

| Where | What you get |
|---|---|
| [Any agent with skills](#a-skill-for-any-agent) | The agent is told to run the ref before it says "done" |
| [Claude Code](#claude-code) | A hook runs it every time files changed. The agent cannot forget it |
| [Codex](#codex) | The skill, or the same hook |
| [Cursor, OpenCode, Gemini CLI](#cursor-opencode-and-gemini-cli) | The skill |
| [git](#before-a-git-push) | No push while a test is broken |
| [GitHub](#on-a-pull-request) | A verdict on every pull request |

## A skill for any agent

```sh
npx skills add deepvariance/touchdown -g
```

It asks which agents you use. Without `-g` the skill goes into the current project, for everyone who works on it. Or name your agents:

```sh
npx skills add deepvariance/touchdown -g -a codex -a cursor
```

The skill is [one page of text](../plugins/touchdown-ref/skills/touchdown-ref/SKILL.md). It tells the agent to report the verdict as it is, to leave old failures alone, and never to change a test to get a better verdict. A model can still forget it. To ask for it, write "run the touchdown ref".

**If your agent runs its commands in a sandbox**, as Codex does by default, the ref cannot start its own sandbox inside that one, and npx may have no internet. Then there is no verdict: you see `NO CALL` with "This computer has no sandbox", or an error of npx. The skill tells the agent to ask you whether it may run this one command outside its sandbox. You can also run it yourself in a terminal. Do not run `touchdown trust` for this: it would let the tests run without any sandbox.

## Claude Code

In a session, with Claude Code 2.1.275 or later:

```text
/plugin install touchdown-ref --marketplace deepvariance/touchdown
```

Or in your terminal, with any version that has plugins:

```sh
claude plugin marketplace add deepvariance/touchdown
claude plugin install touchdown-ref@touchdown
```

It brings the skill and a hook, so you do not need the skill from above as well. When Claude says that it is done, the hook runs the ref:

| Verdict | What happens |
|---|---|
| `NO GOOD` | Claude gets the names of the broken tests and goes on working. This happens once for each of your messages. If a test is still broken after that, you get one line, and Claude may stop |
| `TOUCHDOWN`, `FAILED BEFORE TOO`, `NO CALL` | You get one line, with the tests that fail if it is `NO CALL`. Claude gets nothing |

- It does nothing when no file changed since your message, or when git does not know the project.
- It stops after 5 minutes, and says so. To wait less, set `TOUCHDOWN_REF_SECONDS` before you start Claude Code, for example to `60`. If your tests need longer than 5 minutes, use only the skill.
- You wait while your tests run. If you do not want that after each message, use only the skill.
- Your tests run in Touchdown's sandbox, without internet.

To remove it: `claude plugin uninstall touchdown-ref@touchdown`.

## Codex

The skill:

```sh
npx skills add deepvariance/touchdown -g -a codex
```

The hook is the same file as for Claude Code, because Codex gives its hooks the same questions and takes the same answers:

```sh
mkdir -p ~/.codex/hooks
curl -fsSL https://raw.githubusercontent.com/deepvariance/touchdown/main/plugins/touchdown-ref/hooks/ref.mjs -o ~/.codex/hooks/touchdown-ref.mjs
```

Put this into `~/.codex/hooks.json`. If you have that file already, add the two parts to it:

```json
{
  "hooks": {
    "UserPromptSubmit": [
      { "hooks": [{ "type": "command", "command": "node ~/.codex/hooks/touchdown-ref.mjs", "timeout": 20 }] }
    ],
    "Stop": [
      {
        "hooks": [
          {
            "type": "command",
            "command": "node ~/.codex/hooks/touchdown-ref.mjs",
            "timeout": 330,
            "statusMessage": "Touchdown ref: running your tests"
          }
        ]
      }
    ]
  }
}
```

Codex runs a new hook only after you allowed it: open `/hooks`.

## Cursor, OpenCode and Gemini CLI

All three read skills from `~/.agents/skills` and from `.agents/skills` in the project:

```sh
npx skills add deepvariance/touchdown -g -a cursor
npx skills add deepvariance/touchdown -g -a opencode
npx skills add deepvariance/touchdown -g -a gemini-cli
```

## Before a git push

Save this as `.git/hooks/pre-push` in your project, and run `chmod +x .git/hooks/pre-push`:

```sh
#!/bin/sh
# Git tells its hooks about this repository. The ref looks for itself.
unset $(git rev-parse --local-env-vars)
npx -y @deepvariance/touchdown ref </dev/null
# Only NO GOOD stops the push.
[ $? -ne 2 ]
```

It tests your folder as it is now, also what you have not committed. `git push --no-verify` goes around it.

With [pre-commit](https://pre-commit.com), put this in `.pre-commit-config.yaml` and run `pre-commit install -t pre-push`. It needs no Node:

```yaml
repos:
  - repo: https://github.com/deepvariance/touchdown
    rev: v0.11.0                              # `pre-commit autoupdate` puts the newest release here
    hooks:
      - id: touchdown-ref
        args: [--check, npm test]            # may be left out
```

## On a pull request

```yaml
name: Ref
on: pull_request
permissions:
  contents: read
jobs:
  ref:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v7
        with: { fetch-depth: 2, persist-credentials: false }
      - run: npm ci                          # what your tests need
      - uses: deepvariance/touchdown@v0.11.0
        with:
          check: npm test                    # may be left out
```

[What it does, and its options](guide.md#in-a-pull-request).

## What we tried, and what we did not

On 27 December 2026, on a Mac, with Touchdown 0.7.0:

| Recipe | Tried | Not tried |
|---|---|---|
| Skill | Installed from a folder with `npx skills` for all five agents. OpenCode 1.19.6 lists it | Whether a model follows it |
| Claude Code | Checked and installed with Claude Code 2.1.355. The hook ran with the input from the documentation, for each verdict | A whole session with a model |
| Codex | The hook ran with the input from the documentation | Codex itself |
| Cursor, Gemini CLI | The folder is the one in their documentation | The programs themselves |
| git | Real pushes to a local repository, also from a linked worktree | |
| pre-commit | Real pushes with pre-commit 4.3.0 to a local repository, also from a linked worktree | Linux |
| GitHub Action | Its own tests run with every change | |

If one of them does not work for you, please [tell us](https://github.com/deepvariance/touchdown/issues).

The formats are from the documentation of [skills](https://github.com/vercel-labs/skills/blob/main/docs/creating-skills.md), Claude Code [hooks](https://code.claude.com/docs/en/hooks) and [plugins](https://code.claude.com/docs/en/plugins/install), Codex [hooks](https://developers.openai.com/codex/hooks) and [skills](https://developers.openai.com/codex/skills), [Cursor](https://cursor.com/docs/context/skills), [OpenCode](https://opencode.ai/docs/skills/), [Gemini CLI](https://github.com/google-gemini/gemini-cli/blob/main/docs/cli/skills.md) and [git](https://git-scm.com/docs/githooks#_pre_push).
