#!/usr/bin/env python3
"""Run cubic on a pull request and publish its findings.

  review_bot.py run <reviewer> --base main --out result.json
  review_bot.py publish --pr 12 --sha abc --base main --results dir --run-url url
  review_bot.py settle --pr 12 --sha abc
  review_bot.py gate --pr 12 --sha abc
  review_bot.py rerun-builds --pr 12
"""

from __future__ import annotations

import argparse
import dataclasses
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import time
from collections.abc import Callable
from dataclasses import dataclass, field
from enum import StrEnum
from pathlib import Path

# Set by Actions, so the bot works in any repository that calls the workflow.
REPO = os.environ.get("GITHUB_REPOSITORY", "Nichokas/SDAT")
MARKER = "<!-- review-bot -->"
# Build workflows wait for this line in the comment before they start.
VERDICT = re.compile(r"<!-- review-bot-verdict:([0-9a-f]+):(pass|block) -->")
# The inline_key of each finding, empty when a reviewer failed. `settle` looks for their threads.
FINDINGS = re.compile(r"<!-- review-bot-findings:([0-9a-f ]*) -->")
GATE_JOB = "Review gate"
GATE_POLL_SECONDS = 30
# Step timeouts conclude as failure; timed_out is kept in case GitHub reports it.
GATE_FAILURES = {"failure", "timed_out"}
BOT_LOGIN = "github-actions[bot]"
# GitHub rejects comments over 65536 characters; the margin holds the table and footer.
MAX_FINDINGS_CHARS = 60000
SEVERITY_ORDER = ["critical", "major", "minor", "info"]
TEST_DIRS = {"test", "tests"}


@dataclass(frozen=True)
class Finding:
    severity: str
    file: str
    line: int | None
    title: str
    body: str


class Status(StrEnum):
    COMPLETED = "completed"
    # The reviewer could not run for a reason outside this PR, so it neither passes nor blocks it.
    SKIPPED = "skipped"
    FAILED = "failed"


@dataclass(frozen=True)
class Result:
    reviewer: str
    status: Status
    findings: list[Finding] = field(default_factory=list)
    note: str = ""


@dataclass(frozen=True)
class Output:
    stdout: str
    stderr: str
    exit_code: int


def severity(raw: object) -> str:
    aliases = {
        "p0": "critical",
        "p1": "major",
        "high": "major",
        "p2": "minor",
        "medium": "minor",
        "p3": "info",
        "low": "info",
        "trivial": "info",
    }
    value = str(raw).strip().lower()
    value = aliases.get(value, value)
    return value if value in SEVERITY_ORDER else "info"


def json_object(text: str) -> dict | None:
    try:
        value = json.loads(text)
    except json.JSONDecodeError:
        return None
    return value if isinstance(value, dict) else None


def parse_cubic(reviewer: str, output: Output) -> Result:
    report = json_object(output.stdout) or {}
    issues = report.get("issues")
    if not isinstance(issues, list):
        return Result(reviewer, Status.FAILED)
    # Exit 1 means findings or an error, and a logged-out run reports `"issues": []` with `error`.
    completed = not report.get("error") and (output.exit_code == 0 or bool(issues))
    return Result(
        reviewer,
        Status.COMPLETED if completed else Status.FAILED,
        findings=[
            Finding(
                severity=severity(issue.get("priority")),
                file=issue.get("file", ""),
                line=issue.get("line"),
                title=issue.get("title", ""),
                body=issue.get("description", ""),
            )
            for issue in issues
        ],
    )


@dataclass(frozen=True)
class Reviewer:
    label: str
    secret: str
    install: str
    command: Callable[[str], list[str]]
    parse: Callable[[str, Output], Result]


REVIEWERS = {
    "cubic": Reviewer(
        label="cubic",
        secret="CUBIC_API_KEY",
        # The installer would also set up git-ai, which leaves a daemon running.
        install=(
            "curl -fsSL https://cubic.dev/install"
            ' | CUBIC_DISABLE_GIT_AI=true CUBIC_INSTALL_DIR="$HOME/.local/bin" bash'
        ),
        command=lambda base: ["cubic", "review", "--base", base, "--json"],
        parse=parse_cubic,
    ),
}


INSTALL_ATTEMPTS = 5
INSTALL_RETRY_SECONDS = 20
REVIEW_TIMEOUT_SECONDS = 35 * 60


def cli_cache() -> Path:
    return Path(os.environ.get("REVIEW_BOT_CLI_CACHE", Path.home() / ".cache/review-bot-cli"))


def install(script: str) -> None:
    # Installers fail on transient network or GitHub API errors, which a rerun fixes.
    for attempt in range(1, INSTALL_ATTEMPTS + 1):
        try:
            subprocess.run(["bash", "-o", "pipefail", "-c", script], check=True)
            return
        except subprocess.CalledProcessError:
            if attempt == INSTALL_ATTEMPTS:
                raise
            print(f"Install failed (attempt {attempt}), retrying", file=sys.stderr)
            time.sleep(INSTALL_RETRY_SECONDS * attempt)


def file_sha256(path: Path) -> str:
    with path.open("rb") as handle:
        return hashlib.file_digest(handle, "sha256").hexdigest()


def install_cli(binary: str, script: str) -> None:
    bin_dir = Path.home() / ".local/bin"
    bin_dir.mkdir(parents=True, exist_ok=True)
    cached = cli_cache() / binary
    try:
        install(script)
    except subprocess.CalledProcessError:
        # Last resort: the binary from an earlier successful install, restored by the workflow cache.
        if not cached.exists():
            raise
        print(f"Install failed, using the cached {binary}", file=sys.stderr)
        shutil.copy2(cached, bin_dir / binary)
        return
    installed = bin_dir / binary
    if installed.exists() and (not cached.exists() or file_sha256(installed) != file_sha256(cached)):
        cached.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(installed, cached)
        # The workflow saves the cache only when the installed binary is new or changed.
        if output := os.environ.get("GITHUB_OUTPUT"):
            with open(output, "a") as handle:
                handle.write("cli_installed=true\n")


def run_review(name: str, base: str) -> Result:
    reviewer = REVIEWERS[name]
    command = reviewer.command(base)
    os.environ["PATH"] += f":{Path.home() / '.local/bin'}"
    if not shutil.which(command[0]):
        install_cli(command[0], reviewer.install)
    try:
        process = subprocess.run(
            command,
            capture_output=True,
            text=True,
            stdin=subprocess.DEVNULL,
            check=False,
            timeout=REVIEW_TIMEOUT_SECONDS,
        )
    except subprocess.TimeoutExpired as exc:
        stdout, stderr = (
            stream.decode(errors="replace") if isinstance(stream, bytes) else (stream or "")
            for stream in (exc.stdout, exc.stderr)
        )
        print(stdout, stderr, sep="\n", file=sys.stderr)
        partial = reviewer.parse(name, Output(stdout, stderr, 124))
        return Result(name, Status.FAILED, findings=partial.findings, note="Timed out.")
    # Errors stay in the job log, where GitHub masks secrets; the public comment links to it.
    print(process.stdout, process.stderr, sep="\n", file=sys.stderr)
    return reviewer.parse(name, Output(process.stdout, process.stderr, process.returncode))


def load_results(directory: Path) -> list[Result]:
    results = []
    for name in REVIEWERS:
        path = directory / f"{name}.json"
        if not path.exists():
            results.append(Result(name, Status.FAILED))
            continue
        data = json.loads(path.read_text())
        data["status"] = Status(data["status"])
        data["findings"] = [Finding(**finding) for finding in data["findings"]]
        results.append(Result(**data))
    return results


def render_finding(finding: Finding) -> str:
    location = f"{finding.file}:{finding.line}" if finding.line else finding.file
    text = f"**{finding.severity}** · `{location}` · {finding.title}\n\n{finding.body}\n"
    # A finding can quote `@scope/pkg`; the zero-width space keeps GitHub from pinging that user.
    return text.replace("@", "@\u200b")


def render(results: list[Result], sha: str, base: str, run_url: str) -> str:
    rows = []
    sections = []
    budget = MAX_FINDINGS_CHARS
    for result in results:
        label = REVIEWERS[result.reviewer].label
        count = len(result.findings)
        outcome = f"{count} finding{'' if count == 1 else 's'}" if count else "clean"
        if result.status is Status.FAILED:
            outcome = f"**failed** after {outcome}" if count else "**failed**, no review"
        elif result.status is Status.SKIPPED:
            outcome = "skipped"

        # Dropping whole findings keeps the HTML valid, which a cut at a character count would not.
        kept = []
        ordered = sorted(result.findings, key=lambda f: SEVERITY_ORDER.index(f.severity))
        for text in map(render_finding, ordered):
            if len(text) <= budget:
                budget -= len(text)
                kept.append(text)
        omitted = count - len(kept)
        note = " ".join(
            filter(None, [result.note, f"{omitted} omitted, see the result artifact." if omitted else ""])
        )

        rows.append(f"| {label} | {outcome} | {note} |")
        if kept:
            findings = "\n".join(kept)
            sections.append(f"<details><summary>{label} ({count})</summary>\n\n{findings}\n</details>")

    verdict = "pass" if builds_may_run(results) else "block"
    failed = any(result.status is Status.FAILED for result in results)
    keys = [] if failed else [inline_key(r.reviewer, f) for r in results for f in r.findings]
    return "\n\n".join(
        [
            MARKER,
            f"<!-- review-bot-verdict:{sha}:{verdict} -->",
            f"<!-- review-bot-findings:{' '.join(keys)} -->",
            f"### Review bot: `{sha[:7]}` against `{base}`",
            "\n".join(["| Reviewer | Result | Note |", "| --- | --- | --- |", *rows]),
            *sections,
            f"Comment `/review` to run again. [Logs]({run_url})",
        ]
    )


def gh_api(*args: str, body: dict | None = None) -> str:
    process = subprocess.run(
        ["gh", "api", *args],
        input=json.dumps(body) if body else None,
        capture_output=True,
        text=True,
        check=False,
    )
    if process.returncode:
        # CalledProcessError leaves stderr out of its message, which hides GitHub's error text.
        print(process.stderr, file=sys.stderr)
        process.check_returncode()
    return process.stdout


def find_comment(pr: int) -> dict | None:
    pages = json.loads(
        gh_api("--paginate", "--slurp", f"repos/{REPO}/issues/{pr}/comments?per_page=100")
    )
    for comment in (comment for page in pages for comment in page):
        if comment["user"]["login"] == BOT_LOGIN and MARKER in comment["body"]:
            return comment
    return None


def upsert_comment(pr: int, body: str) -> None:
    if comment := find_comment(pr):
        gh_api(
            "-X", "PATCH", f"repos/{REPO}/issues/comments/{comment['id']}",
            "--input", "-", body={"body": body},
        )
        return
    gh_api("-X", "POST", f"repos/{REPO}/issues/{pr}/comments", "--input", "-", body={"body": body})


def commentable_lines(patch: str) -> set[int]:
    """New-side lines GitHub accepts review comments on: added and context lines of the hunks."""
    lines = set()
    line = 0
    for row in patch.splitlines():
        if hunk := re.match(r"@@ -\d+(?:,\d+)? \+(\d+)", row):
            line = int(hunk.group(1))
        elif not row.startswith(("-", "\\")):
            lines.add(line)
            line += 1
    return lines


def inline_key(reviewer: str, finding: Finding) -> str:
    key = f"{reviewer}\0{finding.file}\0{finding.line}\0{finding.title}"
    return hashlib.sha256(key.encode()).hexdigest()[:16]


def inline_comments(
    results: list[Result], diff: dict[str, set[int]], posted: set[str]
) -> list[dict]:
    comments = []
    for result in results:
        label = REVIEWERS[result.reviewer].label
        for finding in result.findings:
            key = inline_key(result.reviewer, finding)
            if finding.line not in diff.get(finding.file, set()) or key in posted:
                continue
            posted.add(key)
            text = f"**{finding.severity}** · {label} · {finding.title}\n\n{finding.body}\n"
            comments.append(
                {
                    "path": finding.file,
                    "line": finding.line,
                    "side": "RIGHT",
                    "body": text.replace("@", "@\u200b") + f"\n<!-- review-bot:{key} -->",
                }
            )
    return comments


def changed_files(pr: int) -> list[dict]:
    pages = json.loads(gh_api("--paginate", "--slurp", f"repos/{REPO}/pulls/{pr}/files?per_page=100"))
    return [file for page in pages for file in page]


def only_tests(files: list[dict]) -> bool:
    # A file moved into a test directory leaves the code it came from, so both paths count.
    paths = [f[key] for f in files for key in ("filename", "previous_filename") if key in f]
    return bool(paths) and all(TEST_DIRS.intersection(Path(path).parts[:-1]) for path in paths)


def post_inline(pr: int, sha: str, results: list[Result], files: list[dict]) -> None:
    diff = {f["filename"]: commentable_lines(f.get("patch", "")) for f in files}
    pages = json.loads(
        gh_api("--paginate", "--slurp", f"repos/{REPO}/pulls/{pr}/comments?per_page=100")
    )
    posted = {
        match.group(1)
        for page in pages
        for comment in page
        if comment["user"]["login"] == BOT_LOGIN
        and (match := re.search(r"<!-- review-bot:(\w+) -->", comment["body"]))
    }
    comments = inline_comments(results, diff, posted)
    if comments:
        gh_api(
            "-X", "POST", f"repos/{REPO}/pulls/{pr}/reviews", "--input", "-",
            body={"commit_id": sha, "event": "COMMENT", "comments": comments},
        )


def approval_reason(results: list[Result], files: list[dict]) -> str | None:
    """Why the bot approves the PR, or None if it does not."""
    if not builds_may_run(results):
        return None
    if any(result.status is Status.COMPLETED for result in results):
        return "Every reviewer that ran is clean."
    # The ignore rules can come from the PR itself, so a skip alone must not approve code.
    if only_tests(files):
        return "Only tests changed, and the reviewers skip those."
    return None


def builds_may_run(results: list[Result]) -> bool:
    # A skipped reviewer has nothing to fix, so it must not hold the builds back forever.
    return all(r.status is not Status.FAILED and not r.findings for r in results)


def verdict(pr: int, sha: str) -> str | None:
    comment = find_comment(pr)
    match = VERDICT.search(comment["body"]) if comment else None
    return match.group(2) if match and match.group(1) == sha else None


def gate(pr: int, sha: str, keep_waiting: bool = False) -> bool:
    """Wait until the reviewers have finished on sha; True if the builds may run.

    keep_waiting holds the gate through a block verdict, for builds that rerun-builds cannot
    restart (Depot CI): a later `/review` that passes the same sha then releases them.
    """
    while True:
        data = json.loads(gh_api(f"repos/{REPO}/pulls/{pr}"))
        if data.get("state") == "closed":
            print(f"#{pr} is closed.")
            return False
        if data["head"]["sha"] != sha:
            print(f"{sha[:7]} is no longer the head of #{pr}.")
            return False
        if data["draft"] or (data["head"]["repo"] or {}).get("full_name") != REPO:
            print("The review bot does not run on drafts or forks.")
            return True
        if (result := verdict(pr, sha)) and (result == "pass" or not keep_waiting):
            return result == "pass"
        time.sleep(GATE_POLL_SECONDS)


def rerun_builds(pr: int) -> None:
    """Rerun the builds whose gate failed on the head of pr, once the reviewers pass it."""
    sha = json.loads(gh_api(f"repos/{REPO}/pulls/{pr}"))["head"]["sha"]
    if verdict(pr, sha) != "pass":
        return
    runs = json.loads(
        gh_api(f"repos/{REPO}/actions/runs?head_sha={sha}&event=pull_request&per_page=100")
    )["workflow_runs"]
    # Runs come newest first; an older run of a workflow is superseded by its newest one.
    latest = {}
    for run in runs:
        latest.setdefault(run["workflow_id"], run)
    for run in latest.values():
        if run["conclusion"] not in GATE_FAILURES:
            continue
        jobs = json.loads(gh_api(f"repos/{REPO}/actions/runs/{run['id']}/jobs?filter=latest"))["jobs"]
        # The gate is a called workflow, so its job is listed as "Review gate / wait".
        if any(
            job["name"].split(" / ")[0] == GATE_JOB and job["conclusion"] in GATE_FAILURES
            for job in jobs
        ):
            print(f"#{pr}: rerunning {run['name']}")
            gh_api("-X", "POST", f"repos/{REPO}/actions/runs/{run['id']}/rerun-failed-jobs")


THREADS_QUERY = """
query($owner: String!, $name: String!, $pr: Int!, $endCursor: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $pr) {
      reviewThreads(first: 100, after: $endCursor) {
        pageInfo { hasNextPage endCursor }
        nodes {
          isResolved
          comments(first: 100) { nodes { body author { __typename login } } }
        }
      }
    }
  }
}
"""


def review_threads(pr: int) -> list[dict]:
    owner, name = REPO.split("/")
    pages = json.loads(
        gh_api(
            "graphql", "--paginate", "--slurp", "-f", f"query={THREADS_QUERY}",
            "-f", f"owner={owner}", "-f", f"name={name}", "-F", f"pr={pr}",
        )
    )
    return [
        thread
        for page in pages
        for thread in page["data"]["repository"]["pullRequest"]["reviewThreads"]["nodes"]
    ]


def can_write(login: str) -> bool:
    # author_association does not tell this: it also marks read-only collaborators and members.
    access = json.loads(gh_api(f"repos/{REPO}/collaborators/{login}/permission"))
    return access["permission"] in {"admin", "write"}


def all_settled(keys: set[str], threads: list[dict]) -> bool:
    """True if every thread of the bot is resolved and someone with write access answered each key."""
    answers = {}
    for thread in threads:
        first, *replies = thread["comments"]["nodes"]
        author = first["author"] or {}
        # GraphQL names the bot without the "[bot]" that REST adds.
        if (author.get("__typename"), author.get("login")) != ("Bot", "github-actions"):
            continue
        if not (match := re.search(r"<!-- review-bot:(\w+) -->", first["body"])):
            continue
        if not thread["isResolved"]:
            return False
        people = [r["author"]["login"] for r in replies if (r["author"] or {}).get("__typename") == "User"]
        answers.setdefault(match.group(1), set()).update(people)
    # A finding outside the diff has no thread to answer, so only another review can clear it.
    if not keys or not all(answers.get(key) for key in keys):
        return False
    writers = {login for login in set().union(*(answers[key] for key in keys)) if can_write(login)}
    return all(answers[key] & writers for key in keys)


def settle(pr: int, sha: str) -> bool:
    """Approve a reviewed head whose findings were all answered and resolved, without a new review."""
    comment = find_comment(pr)
    match = VERDICT.search(comment["body"]) if comment else None
    findings = FINDINGS.search(comment["body"]) if comment else None
    if not match or match.groups() != (sha, "block") or not findings:
        return False
    if not all_settled(set(findings.group(1).split()), review_threads(pr)):
        return False
    # A push while the threads were read makes this approval worthless.
    if json.loads(gh_api(f"repos/{REPO}/pulls/{pr}"))["head"]["sha"] != sha:
        return False
    reason = "Every finding was answered and resolved."
    body = comment["body"].replace(match.group(0), f"<!-- review-bot-verdict:{sha}:pass -->", 1)
    # The comment comes last: until it says "pass", another /review can repeat both steps.
    update_approval(pr, sha, reason)
    upsert_comment(pr, f"{body}\n\n{reason}")
    return True


def update_approval(pr: int, sha: str, reason: str | None) -> None:
    pages = json.loads(gh_api("--paginate", "--slurp", f"repos/{REPO}/pulls/{pr}/reviews?per_page=100"))
    approvals = [
        review
        for page in pages
        for review in page
        if review["user"]["login"] == BOT_LOGIN and review["state"] == "APPROVED"
    ]
    if reason:
        if not any(review["commit_id"] == sha for review in approvals):
            gh_api(
                "-X", "POST", f"repos/{REPO}/pulls/{pr}/reviews", "--input", "-",
                body={"commit_id": sha, "event": "APPROVE", "body": reason},
            )
        return
    # Without branch protection GitHub keeps an approval across pushes, so a new finding has to retract it.
    for review in approvals:
        gh_api(
            "-X", "PUT", f"repos/{REPO}/pulls/{pr}/reviews/{review['id']}/dismissals", "--input", "-",
            body={"message": f"`{sha[:7]}` is not clean."},
        )


def publish(
    pr: int, sha: str, base: str, results: list[Result], run_url: str, fork: bool = False
) -> None:
    # Runs for older commits can still be publishing; they must not replace a newer review.
    pull = json.loads(gh_api(f"repos/{REPO}/pulls/{pr}"))
    if pull["head"]["sha"] != sha:
        print(f"{sha[:7]} is no longer the head of #{pr}; skipping.")
        return
    upsert_comment(pr, render(results, sha, base, run_url))
    files = changed_files(pr)
    post_inline(pr, sha, results, files)
    # A fork's approval stays with a person: the bot only comments, and leaves their review alone.
    if not fork:
        # GitHub lists at most 3000 files, and the rest could be code.
        complete = len(files) == pull["changed_files"]
        update_approval(pr, sha, approval_reason(results, files if complete else []))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)

    run_cmd = commands.add_parser("run")
    run_cmd.add_argument("reviewer", choices=REVIEWERS)
    run_cmd.add_argument("--base", required=True)
    run_cmd.add_argument("--out", type=Path, required=True)

    publish_cmd = commands.add_parser("publish")
    publish_cmd.add_argument("--pr", type=int, required=True)
    publish_cmd.add_argument("--sha", required=True)
    publish_cmd.add_argument("--base", required=True)
    publish_cmd.add_argument("--results", type=Path, required=True)
    publish_cmd.add_argument("--run-url", required=True)
    publish_cmd.add_argument("--fork", action="store_true")

    settle_cmd = commands.add_parser("settle")
    settle_cmd.add_argument("--pr", type=int, required=True)
    settle_cmd.add_argument("--sha", required=True)

    gate_cmd = commands.add_parser("gate")
    gate_cmd.add_argument("--pr", type=int, required=True)
    gate_cmd.add_argument("--sha", required=True)
    gate_cmd.add_argument("--keep-waiting", action="store_true")

    rerun_cmd = commands.add_parser("rerun-builds")
    rerun_cmd.add_argument("--pr", type=int, required=True)

    args = parser.parse_args()
    if args.command == "run":
        result = run_review(args.reviewer, args.base)
        args.out.write_text(json.dumps(dataclasses.asdict(result)))
    elif args.command == "publish":
        publish(args.pr, args.sha, args.base, load_results(args.results), args.run_url, args.fork)
    elif args.command == "settle":
        settled = settle(args.pr, args.sha)
        print("Approved without a new review." if settled else "A new review is needed.")
        if settled and (output := os.environ.get("GITHUB_OUTPUT")):
            with open(output, "a") as handle:
                handle.write("settled=true\n")
    elif args.command == "gate":
        if not gate(args.pr, args.sha, args.keep_waiting):
            sys.exit(
                "The reviewers did not pass this commit. Fix the findings and push, "
                "or answer and resolve their threads and comment /review: a pass starts the builds."
            )
    else:
        rerun_builds(args.pr)


if __name__ == "__main__":
    main()
