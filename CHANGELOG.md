# Changelog

The format follows [Keep a Changelog](https://keepachangelog.com), and versions follow [Semantic Versioning](https://semver.org).

## Unreleased

## 0.11.0 - 2026-12-29

- `touchdown ref --last 20` tests each of the last 20 commits and shows the record: which ones broke a test, which commit repaired it, and the most commits in a row where all tests passed. It names no authors. See [The record of the last commits](docs/guide.md#the-record-of-the-last-commits)
- In PHP projects, Touchdown uses the `test` script of `composer.json` when the packages are installed. Before, it started Pest or PHPUnit directly and missed the options in that script. Thanks to @jay23606
- `composer test` counts as running tests and not as a download, and Composer no longer ends it after five minutes
- In Java projects with their own Maven (`mvnw`), Touchdown runs the tests with it, so Maven does not have to be installed. Thanks to @jay23606
- A Java project whose `gradlew` or `mvnw` is not executable, as happens when it was committed from Windows, is checked by starting the wrapper with `sh` instead of failing with "Permission denied". Thanks to @sarthakshetty94
- A provider with one model is "ready: 1 model" now, not "1 models". Thanks to @sarthakshetty94

## 0.10.0 - 2026-12-28

- "Open the app, I want to try it" works now. The agent can start an app or a dev server that stays open while you go on. You see that it runs, and `/stop` ends it. It also ends when you leave Touchdown, even if Touchdown crashes. If it has to run outside the sandbox, you are asked first. See [Apps and servers that stay open](docs/guide.md#apps-and-servers-that-stay-open)
- When a command leaves a program running, Touchdown still ends it, but now it says so. Before, the agent could tell you that an app was running although it was closed already, and then look for a mistake in the app
- The agent is asked to say in a line what it does before each step, and is reminded when it goes on without a word
- What you type while it works gets a short answer first, and then the work goes on
- `F5` goes on when work was stopped or failed, for example after an accidental `Esc`. What was already done stays. The same is offered on the screen as *Go on*, for terminals that use `F5` themselves
- `!git status` runs a command yourself. The output becomes part of the conversation, and no model is asked until you send a message. It runs like in your own terminal, without the sandbox. Only a `!` that you type does this, never a pasted text
- `?` in the empty box shows the keys
- `Ctrl+G` opens the message in your editor (`$VISUAL` or `$EDITOR`)
- `Ctrl+Z` goes back to the shell, and `fg` returns
- `Ctrl+L` draws the screen again, for example when another program wrote over it
- `/copy` puts the last answer on the clipboard, also over SSH
- In the text box, `Ctrl+_` takes back changes, also when `Esc` emptied it by accident, and `Alt+_` brings them back. `Ctrl+Y` puts back what `Ctrl+U`, `Ctrl+K` or `Ctrl+W` cut. `Alt+D` and `Alt+Delete` cut the word ahead, and `Ctrl+H` deletes to the left

`touchdown ref`, when a test failed before your change too:

- A new unhandled error in Vitest or a new obsolete snapshot in Jest is no longer hidden behind the old failure. It said FAILED BEFORE TOO, and now it says NO GOOD and names the error or the snapshot, or NO CALL if it is not clear that it is new
- A test that only prints words like "coverage threshold not met" no longer leads to NO GOOD. The answer is NO CALL, because the output looks like a missed limit

And when nothing but such an error or snapshot failed before:

- A test that fails now is NO GOOD. It said NO CALL

Installing:

- Installing with npm or `npx` in the first minutes after a release could end with "Touchdown has no program for" your system. New versions now appear when everything they need can be downloaded, and the message names a command that helps

## 0.9.2 - 2026-12-28

Please update if you use `touchdown ref` with Python: it could say TOUCHDOWN although the tests of pytest never ran.

`touchdown ref`:

- Python projects that list pytest in a file such as `requirements.txt`, or have tests that only pytest runs, are tested with pytest. Before, `unittest` left these tests out without a word, and could even say TOUCHDOWN if it found others
- If pytest is not installed, it says so and names the command that installs it. What `unittest` can run is still tested, so a break there is `NO GOOD`, but a pass is not `TOUCHDOWN`. The check in the app does the same
- On Linux, when tests failed before your change too, a new file that is not in git yet no longer turns that answer into NO CALL. The downloads for Linux could not see when a file was made
- Without a sandbox, it says how to get one on your system. For Ubuntu 24.04 the two commands are in [The sandbox on Linux](docs/linux.md)
- After `npx`, the advice names a command that works there: `npx @deepvariance/touchdown` instead of `touchdown`
- A `venv` folder is used like `.venv`
- With no tests to run, it no longer says "compared with" a commit

Everything else:

- A key of OpenAI, Anthropic, Google, OpenRouter and others in your shell is no longer overlooked by `touchdown run`. It says which key it found and how to choose a model. `GEMINI_API_KEY` works like `GOOGLE_API_KEY`
- Adding your own server: if it wants a key, Touchdown asks for it, where it said "Nothing answers". If no models are found at the address, it says so and lets you correct the address
- A mistyped command such as `touchdown reff` suggests the right one, and `touchdown ref --help` and `touchdown login --help` show only their own help
- When you leave after a conversation, the line about `touchdown resume` also comes when the price of the model is not known
- `Ctrl+D` also leaves from a list or a form when nothing is typed

## 0.9.1 - 2026-12-28

Please update: this fixes an undo that could reset files it should not touch.

- `/undo` and `/rewind` no longer touch other files when a name has brackets or `*`. Taking back a change to `app/[id]/page.tsx` could also reset your own work in `app/i/page.tsx`. All versions before had this mistake

Long conversations:

- Files and output that the model has just asked for are no longer cut before it sees them, unless they do not fit. Models with little room write a summary more often for that
- Your first requests, and what you typed while Touchdown worked, survive when a long conversation is shortened, also after `/resume`
- A conversation that is opened again shows the files it had changed, with their lines, and summaries name them again. Very large files are listed without counting their lines
- After `/rewind` or `/undo`, summaries no longer name changes that were taken back
- File names with line breaks can no longer look like your own words in a summary
- The saved file no longer grows by a copy at every shortening. Older files still open. Version 0.9.0 can open the new ones too, but shortens the conversation once more
- `/model` right after sending a message no longer changes the work that has just begun
- Typing in the list of `/rewind` or `/resume` finds only what the list shows, not hidden numbers

`touchdown ref`:

- When a limit for coverage is missed now and was not before, an old failing test no longer hides that. It said FAILED BEFORE TOO, and now it says NO GOOD and names the limit, or NO CALL if the earlier run does not show its coverage
- A script such as `date && jest` counts as one step with tests, so old failures are told apart from new ones
- Messages show the path in your project, not in the temporary copy
- The note about the sandbox also comes when a Go test panics

## 0.9.0 - 2026-12-28

Your work is better protected when something goes wrong: a crash, a closed window or a second one in the same project.

- If Touchdown is killed or the power goes in the middle of the work, the next start offers to take back what it had changed. Changes that may be yours are only shown
- If Touchdown is killed, crashes or its terminal closes, the commands, hooks and tool servers it started end with it. Closing a tool server also ends what it started
- Closing the window or leaving while Touchdown works now stops what it started, and the changes can still be undone
- `touchdown run` and `touchdown parallel` clean up when another program asks them to end, as on Ctrl+C
- Two windows in the same project: each one undoes only its own changes
- A conversation that is open in two windows says so, and neither window can drop what the other one said

Every day:

- `touchdown resume` opens the conversation you used last, with the model you chose for it
- A conversation opened again shows which steps you refused, which were stopped and which failed
- `/model` works while the agent does: the new model takes over with your next message
- A helper that has not started yet can be stopped with Esc or Ctrl+C
- Stop works at once in very large projects, and a plain answer no longer waits for the first save
- "Keep trying" and `/continue` run the check again, so work that still fails is never called done
- After an undo the panel no longer shows the old test result

The ref:

- With an npm script like `lint && test`, a step that fails no longer hides the next ones. The ref runs each step after a failure, so it takes longer in projects with many of them
- When a new failure may come only from the sandbox, a note says so. The verdict stays the same

## 0.8.0 - 2026-12-28

The ref: every wrong "all is well" that we know of is corrected. Please update if you use `touchdown ref`.

- `touchdown ref` tells a new failure from an old one in Python's `unittest` too. Before, it said NO GOOD but did not know since when
- `touchdown ref` no longer says TOUCHDOWN when a test broke in another package of a Cargo workspace: it tests all packages, or those in `default-members` with a note. Touchdown's own check does the same
- With a configured CMake `build` folder, `ctest` is the check, also next to a Makefile
- The ref no longer says FAILED BEFORE TOO when an old failure may hide a new one. After a failure it asks cargo, Gradle and Maven to go on to the end
- NO GOOD now means that something broke since the commit. When tests failed there too and old and new cannot be told apart, the verdict is NO CALL, with the names
- A line about the network no longer hides a test that broke
- The names of failed tests are read from Mocha, Maven, Gradle, minitest, XCTest, Swift Testing, AVA, `dotnet test` and ExUnit too, and from Vitest when pnpm runs it. If they do not add up to the tool's own count, none is given
- Jest tests are named with their file, also outside a `describe`, and so are Pytest files that do not load. A Vitest test such as `foo == /foo` is no longer left out
- The ref can say FAILED BEFORE TOO in Maven, Gradle, .NET and Swift projects: folders that the test command builds again, such as `target`, no longer stand in the way
- When a Pytest file does not load, pytest runs no other test. The ref now asks it to go on, and where it cannot, it no longer says FAILED BEFORE TOO
- When no test passes, now or at the commit, the ref says NO CALL: such tests cannot show what changed
- .NET projects that test several versions at once are tested one version after the other, because the versions write into each other's lines. When a name still gets lost, the ref no longer gives up, and accuses nobody because of it
- If `make test` passes but `CMakeLists.txt` has tests that it may leave out, the ref says NO CALL and how to include them
- To compare with the commit, Composer's `vendor`, Mix's `deps` and ignored `Gemfile.lock`, `composer.lock`, `mix.lock` and `Package.resolved` come along

The first minutes, local models and large projects:

- A sign-in that fails stays where it was and says why. What was offered at the start stays after you connect
- Touchdown says how to start Ollama and LM Studio, and what to do when Ollama has no models yet
- Ollama: Touchdown uses the room that a model really has and shortens long conversations in time. Before, Ollama dropped the oldest part without a word
- When Ollama gives a model little room, Touchdown says so once, and how to raise it
- The list of providers starts at one whose key is in your shell, or at a running Ollama that has models
- A key that could not be checked, for example without internet, does not have to be pasted again
- Lists of models without details show the newest first and leave out models that cannot write code
- Connection problems are said in plain words, and a wrong key from your shell is named
- When tests still fail, the first offer is "Keep trying", not "Commit this"
- The first edit in a large project waits much less for undo: with 20,000 files 1.6 seconds instead of 8.5, measured with a model that answers at once
- A long address is copied as one line
- `touchdown doctor` says once that no model is connected

## 0.7.1 - 2026-12-27

- When `touchdown ref` makes no call because something was blocked or did not answer, it shows the lines that say what was in the way, and how to run the tests yourself
- The ref in other coding agents: a skill for Claude Code, Codex, Cursor, OpenCode and Gemini CLI, and a Claude Code plugin that runs it when Claude says it is done
- The ref before a push: a hook for pre-commit, `touchdown-ref`. Only NO GOOD stops the push
- Install with mise or `cargo binstall`

## 0.7.0 - 2026-12-27

New: the ref

- `touchdown ref` runs your tests on the work of any coding agent and gives a verdict: TOUCHDOWN, NO GOOD, FAILED BEFORE TOO or NO CALL. It needs no model and no key, and also shows skipped tests and changed or deleted test files
- A GitHub Action that runs `touchdown ref` on a pull request and writes the verdict into the job summary. It needs only `contents: read`, and no key

Better at finishing a task:

- When the model thinks until its answer is full, it now goes on from where it was. Before, it started to think from the beginning, sometimes several times in a row
- When the agent has only looked around for a while, it is reminded to make a first version of the change and test it
- Long test output no longer hides which tests failed

## 0.6.0 - 2026-12-27

Safety. Please update.

- Private files behind links are closed in subfolders too, and stay closed when folders are renamed
- Links that go in circles no longer slow down opening a project, and no file behind them is missed when you accept it. A project or plugin whose files cannot all be checked stays off, and Touchdown says why
- The sandbox works on NixOS when `bubblewrap` is installed for the system
- Linux: a project's `.env` can be a link

New:

- A notification when the work is done or Touchdown needs your answer, if you look elsewhere. Where the terminal cannot show one, the bell. `notify = false` turns it off
- Terminals that support OSC 7501, such as iTerm2, kitty and Zellij, show whether Touchdown is idle, working, waiting for you, done or failed
- Skills in `~/.agents/skills`, where `npx skills add -g` puts them, work as your own
- Switching to a model that cannot see pictures no longer breaks a conversation that has some
- Large projects need less than half the memory: with 33,000 files about 60 MB instead of 125 MB
- Finds the tests of Haskell projects with Stack or Cabal, and the `test` recipe of a `justfile`. Thanks to @MonikaDvorackova
- The map of a project knows Terraform and Dart. Thanks to @MonikaDvorackova

## 0.5.0 - 2026-12-27

Safety. Please update: some of these holes are in every earlier version.

- After this update, Touchdown asks once more for each project whose tool servers, hooks, skills or instructions you accepted. A change in a project file that a tool server or hook starts now asks again
- Keys are no longer sent on when a server redirects
- Secrets stay hidden when long text is cut, and search skips folders with keys
- The file tools refuse the same private places as the sandbox, such as `~/.docker` and `~/.config/gh`
- Links in a project can no longer lead the agent to your key files
- Private folders and files that are links, as with many dotfiles setups, are closed too, for the file tools and in the sandbox
- Comments and unusual text blocks can no longer hide a command from the safety rules
- Saved conversations can be opened only by you, and plugins cannot read them. Older ones become private when you resume them
- Helpers use only files of the project, and keep new secret files out of git
- A `keys.toml` with a mistake in it is never written over
- Release builds use exact versions of all GitHub actions

New and faster:

- `↑` brings back what you sent before, also in earlier conversations of the project
- `Ctrl+R` searches in your earlier messages
- `Ctrl+V` adds a screenshot from the clipboard, on macOS and Linux
- A model that cannot see pictures gets the message without them, and you are told
- Searching a large project is about three times faster, and finding a name about twice as fast
- A search says which files were too large to look into, and reading a file says when a very long line was cut
- A conversation that was cut off by a crash or a full disk opens again, and nothing said after that is lost
- Adding a note never replaces a notes file that was saved in another text format
- One broken character in a model's answer no longer makes Touchdown ask, and pay, again

## 0.4.2 - 2026-12-26

- Signing in from an editor works. Editors start `touchdown acp login`, and that waited forever

## 0.4.1 - 2026-12-26

- The first start opens the app itself, not a bare list of providers. You can look around, and type your goal before anything is connected: it starts by itself once a model is there
- Ollama and LM Studio are shown as running when they are, and a key that is already in your shell is used without pasting it again

## 0.4.0 - 2026-12-25

Safety. Please update: some of these holes are in every earlier version.

- A script could delete the project's git history from inside the sandbox. `.git` is now read-only, except for commands that run nothing but git. Its settings and hooks stay read-only even for those; Touchdown asks you when one has to change
- A script could reach Docker from inside the sandbox, and through it the whole computer. That door is closed, on Linux also the one to your desktop session
- Without a sandbox, the project's check ran without a question and with your secret environment variables. You are now asked once for each project, and no ordinary command gets those variables
- "Don't ask again" covered every command that starts with the same two words. It now covers exactly the one you saw
- The fixed rules did not look into `"$(...)"`
- `AGENTS.md` and `CLAUDE.md` count only after you accept the project, and again when they change. In scripts, run `touchdown trust` once
- A tool server that calls its own tool "read only" no longer skips the review
- Saving a note needs your yes after the agent has read web pages or used tool servers
- More kinds of keys are recognised and hidden: npm, GitLab, Hugging Face, Stripe, PyPI and SendGrid
- On Linux, `.env` files in parts of the project are hidden too, not only the one at the top
- Searching for `=>` or `->` no longer counts as changing a file

Longer work.

- When a provider is down or busy, Touchdown keeps trying for up to five minutes and shows that it waits
- `/continue` goes on after a stop, an error or a provider's limit, without a new message. When the provider says when the limit ends, you see it
- A summary of a long conversation now keeps the hard facts: which files changed and how the last check ended
- More providers' ways of saying "this is too long" are understood, so a long conversation is shortened instead of ending in an error
- `touchdown stats` shows time, cost and checks of past requests. The numbers stay in `.brain` on your computer, without the text of your requests
- Sign in to tool servers in the browser: `touchdown mcp login <name>`

Faster and cheaper.

- A failed edit shows the model the closest text with its line numbers, so it need not read the file again
- A file that did not change is not sent twice
- `cargo test` counts as the check when the check is `cargo test -q`, so it does not run again
- When the check is slow, the closest tests run first. The whole check always has the last word, also when the closest tests fail
- `/effort` sets how long the model thinks. By default it thinks harder once the check has failed
- A model that stops in the middle of its thoughts is told to go on. Before, Touchdown could take the broken-off thoughts for the final answer
- At 90% of the spending limit the model is told to finish up, so that work is not cut off in the middle
- Two agents that would do the same work are noticed before they start
- When the agent goes in circles, Touchdown notices, tells the model to step back, and lets it think longer
- Better use of the cache at Anthropic, OpenAI and OpenRouter. `touchdown stats` says when a cache was lost, and why
- DeepSeek's own API refused requests after its model had been thinking. Fixed
- When a provider breaks off in the middle of an answer because it is overloaded, Touchdown tries again

More to trust.

- Projects without tests are at least built, where Touchdown knows how: Rust, Go, TypeScript, Java, Kotlin, .NET, CMake, and any project with a `build` script or target. Touchdown then says that it builds, not that it works
- When the model's indentation was off, an edit could put a line at the wrong level without a word. Now every line moves by the same step, or the edit is refused. An edit that fits two overlapping places is refused too
- When the test program is not installed, Touchdown says that the work is not tested. It no longer counts as a failure
- You are told when the agent changes tests that existed before
- Optional: a second look, where a fresh conversation writes tests for your request (`second_look = true`). Each test must rest on your words or on what worked before, or it is ignored
- Optional: the model sees new problems right after an edit (`edit_check = "auto"`)
- Finding functions and classes misses far fewer, in more languages, and knows about an edit at once. Notes carry a date
- The check is found by itself for .NET, Ruby, PHP and Deno too, and for CMake once there is a configured `build` folder
- Skills with `disable-model-invocation: true` run only when you call them
- A program that a command left running in the background is stopped
- Agents that work side by side could start from an old version of a file that was edited in the same second as the last git command. Fixed
- Projects that measure coverage with a recent `nyc` can run their tests in the sandbox
- [Five promises](docs/promises.md), each with a test, and a [guide for Windows with WSL](docs/windows.md)

## 0.3.1 - 2026-12-23

- Flaky tests are found before the model hears of them. A test that fails is run again, and if the whole check then passes, Touchdown names it as flaky and spends nothing on it
- `check_minutes` sets how long the check may take. Running out of time is no longer called a failure
- The model is told which tests already failed before its changes, when your tests were run on those files

## 0.3.0 - 2026-12-23

- Several agents in one window. Ask in plain words, or just name the separate parts of a job. Every agent gets a tab where you can watch, correct or stop it. The results are combined, tested together and placed in your folder, and one `/undo` takes them back
- `/parallel` takes a normal sentence. The tasks no longer have to be separated with `|`
- Add a skill by pasting a GitHub link or an `npx skills add` line in the chat, with `/skills add`, or with `touchdown skills add`. It can be used at once, without a restart
- Skills that you put in your folder by hand are found during the conversation too
- In lists that you filter by typing, names that match come first
- A shorter README. The keys and commands moved to the guide

## 0.2.0 - 2026-12-22

- A new look. The start screen asks for the goal and offers what makes sense in this folder: run the tests, fix the ones that fail, review open changes, go on with the last conversation, or build something new in an empty folder. Choose with the arrows and `Enter`, or just type
- A panel beside the conversation shows which tests still fail, with a ball on its way to the goal line, and every file that changed. Small windows show it as one line; `Ctrl+P` hides it
- "Touchdown" is said only when the project's own check really passed
- `/diff` shows everything that changed in the conversation, `/diff name` one file. A click on a file in the panel does the same
- Colours follow a light or dark terminal. `theme` in `config.toml` sets one

## 0.1.1 - 2026-12-22

- `/login` works inside the app: choose a provider or a search service, paste its key, and go on in the same conversation. The key is shown as dots and never becomes part of the chat
- Fixed: when a second model checked a risky command, a secret that you had typed in your own message was sent along. It is now hidden there too
- `touchdown doctor` explains why the sandbox may be missing on systems such as Ubuntu 24.04
- Benchmarks against ten other agents, and of memory per session
- Updated libraries

## 0.1.0 - 2026-12-22

First version.

- Agent loop that edits, runs the project's check and fixes failures, with a stronger model as backup
- `.brain`: a private map of the code, notes and conversations
- Providers: TensorFactory, OpenAI, Anthropic, Google, OpenRouter, DeepSeek, Groq, Mistral, xAI, Ollama, LM Studio and others by address
- Full-screen app that follows the window size, with scrolling, copying, a model list and steering while it works
- Images, video, speech, music and transcripts, with pictures shown in the terminal
- Sandbox, fixed safety rules, a second model for risky commands, spending limit and undo
- `/rewind`: back to an earlier message, with the chat, the files, or both
- Long conversations are shortened but keep their newest messages word for word
- `/btw` for questions on the side, `/context` to see what fills the model's memory
- `touchdown run --json` and `--session` for scripts, `touchdown acp` for editors
- Reading web pages, and searching with Brave, Tavily, Exa or SearXNG
- Sign-in with a ChatGPT plan
- Your own rules: allow, ask or block commands, and protect files
- The model is told which tests use the file it changed
- Skills, tool servers (MCP) on your computer or at a web address, hooks, plugins and parallel agents
- Installers for curl, npm, bun and Homebrew
