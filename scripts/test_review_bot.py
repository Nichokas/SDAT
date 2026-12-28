import dataclasses
import json
import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import review_bot
from review_bot import (
    Finding,
    Output,
    Result,
    Status,
    approval_reason,
    commentable_lines,
    inline_comments,
    inline_key,
    only_tests,
    parse_cubic,
    render,
)


def finding(body="body", severity="minor"):
    return Finding(severity, "a.rs", 3, "title", body)


class ParseTests(unittest.TestCase):
    def test_cubic_reports_findings_with_a_nonzero_exit(self):
        issue = {"priority": "P1", "file": "a.rs", "line": 3, "title": "t", "description": "d"}
        result = parse_cubic("cubic", Output(json.dumps({"issues": [issue]}), "", 1))
        self.assertIs(result.status, Status.COMPLETED)
        self.assertEqual(result.findings, [Finding("major", "a.rs", 3, "t", "d")])

    def test_cubic_clean_review_is_clean(self):
        self.assertIs(parse_cubic("cubic", Output('{"issues": []}', "", 0)).status, Status.COMPLETED)

    def test_cubic_error_is_not_a_clean_review(self):
        for stdout, code in [('{"issues": [], "error": "Not logged in"}', 1), ('{"issues": []}', 1), ("", 0)]:
            self.assertIs(parse_cubic("cubic", Output(stdout, "", code)).status, Status.FAILED)


class RenderTests(unittest.TestCase):
    def render(self, *results):
        return render(list(results), "abcdef123", "main", "https://run")

    def test_failed_reviewer_is_never_clean(self):
        comment = self.render(Result("cubic", Status.FAILED))
        self.assertIn("| cubic | **failed**, no review |", comment)

    def test_skipped_reviewer_says_so(self):
        comment = self.render(Result("cubic", Status.SKIPPED, note="Out of included reviews."))
        self.assertIn("| cubic | skipped | Out of included reviews. |", comment)

    def test_mentions_do_not_ping(self):
        comment = self.render(Result("cubic", Status.COMPLETED, [finding("uses @types/node")]))
        self.assertNotIn("@types", comment)

    def test_oversized_review_stays_within_github_limit_and_balanced(self):
        huge = [finding("x" * 30000) for _ in range(5)]
        comment = self.render(Result("cubic", Status.COMPLETED, huge))
        self.assertLess(len(comment), 65536)
        self.assertEqual(comment.count("<details>"), comment.count("</details>"))
        self.assertIn("4 omitted", comment)
        self.assertIn("/review", comment)

    def test_most_severe_finding_comes_first(self):
        comment = self.render(
            Result("cubic", Status.COMPLETED, [finding("low one", "info"), finding("high one", "critical")])
        )
        self.assertLess(comment.index("high one"), comment.index("low one"))


class UpsertTests(unittest.TestCase):
    def upsert(self, comments):
        calls = []

        def fake(*args, body=None):
            calls.append(args)
            return json.dumps([comments]) if "--paginate" in args else ""

        with mock.patch.object(review_bot, "gh_api", fake):
            review_bot.upsert_comment(7, f"{review_bot.MARKER} new")
        return calls[-1]

    def test_rerun_updates_the_existing_comment(self):
        call = self.upsert(
            [{"id": 42, "user": {"login": review_bot.BOT_LOGIN}, "body": f"{review_bot.MARKER} old"}]
        )
        self.assertIn("PATCH", call)
        self.assertIn(f"repos/{review_bot.REPO}/issues/comments/42", call)

    def test_quoted_marker_from_a_person_is_left_alone(self):
        call = self.upsert([{"id": 42, "user": {"login": "someone"}, "body": review_bot.MARKER}])
        self.assertIn("POST", call)


class InlineTests(unittest.TestCase):
    def test_only_new_side_lines_of_hunks_are_commentable(self):
        patch = "@@ -1,3 +1,4 @@\n keep\n-old\n+new\n+added\n keep\n@@ -20 +21,2 @@ fn x\n ctx\n+tail\n\\ No newline at end of file"
        self.assertEqual(commentable_lines(patch), {1, 2, 3, 4, 21, 22})

    def test_findings_outside_the_diff_or_already_posted_are_skipped(self):
        on_diff = Finding("major", "a.rs", 3, "on diff", "ping @someone")
        off_diff = Finding("major", "a.rs", 9, "off diff", "b")
        other_file = Finding("major", "b.rs", 3, "other file", "b")
        no_line = Finding("major", "a.rs", None, "no line", "b")
        old = Finding("major", "a.rs", 3, "already posted", "b")
        results = [Result("cubic", Status.COMPLETED, [on_diff, off_diff, other_file, no_line, old, on_diff])]

        comments = inline_comments(results, {"a.rs": {3}}, {inline_key("cubic", old)})

        self.assertEqual(len(comments), 1)
        self.assertEqual((comments[0]["path"], comments[0]["line"]), ("a.rs", 3))
        self.assertIn(f"<!-- review-bot:{inline_key('cubic', on_diff)} -->", comments[0]["body"])
        self.assertNotIn("@someone", comments[0]["body"])


    def test_same_title_on_two_lines_gets_two_comments(self):
        findings = [Finding("major", "a.rs", 3, "same", "b"), Finding("major", "a.rs", 4, "same", "b")]
        comments = inline_comments([Result("cubic", Status.COMPLETED, findings)], {"a.rs": {3, 4}}, set())
        self.assertEqual([c["line"] for c in comments], [3, 4])


class PublishTests(unittest.TestCase):
    def test_stale_run_does_not_publish(self):
        calls = []

        def fake(*args, body=None):
            calls.append(args)
            return json.dumps({"head": {"sha": "newer"}})

        with mock.patch.object(review_bot, "gh_api", fake):
            review_bot.publish(7, "older", "main", [Result("cubic", Status.COMPLETED)], "url")
        self.assertEqual(calls, [(f"repos/{review_bot.REPO}/pulls/7",)])

    def test_fork_review_comments_without_approving(self):
        with mock.patch.object(
            review_bot, "gh_api", return_value=json.dumps({"head": {"sha": "abc"}, "changed_files": 1})
        ), mock.patch.object(review_bot, "upsert_comment") as comment, mock.patch.object(
            review_bot, "changed_files", return_value=[{"filename": "src/a.rs"}]
        ), mock.patch.object(review_bot, "post_inline"), mock.patch.object(review_bot, "update_approval") as approval:
            review_bot.publish(7, "abc", "main", [Result("cubic", Status.COMPLETED)], "url", fork=True)
            comment.assert_called_once()
            approval.assert_not_called()
            review_bot.publish(7, "abc", "main", [Result("cubic", Status.COMPLETED)], "url")
            approval.assert_called_once_with(7, "abc", "Every reviewer that ran is clean.")

    def test_an_incomplete_file_list_does_not_count_as_only_tests(self):
        files = [{"filename": "tests/a.rs"}]
        for changed, reason in [(1, "Only tests changed, and the reviewers skip those."), (2, None)]:
            pull = json.dumps({"head": {"sha": "abc"}, "changed_files": changed})
            with mock.patch.object(review_bot, "gh_api", return_value=pull), mock.patch.object(
                review_bot, "upsert_comment"
            ), mock.patch.object(review_bot, "changed_files", return_value=files), mock.patch.object(
                review_bot, "post_inline"
            ), mock.patch.object(review_bot, "update_approval") as approval:
                review_bot.publish(7, "abc", "main", [Result("cubic", Status.SKIPPED)], "url")
            approval.assert_called_once_with(7, "abc", reason)

    def test_publish_command_reaches_publish(self):
        with tempfile.TemporaryDirectory() as results, mock.patch.object(
            review_bot, "publish"
        ) as publish, mock.patch(
            "sys.argv",
            ["review_bot.py", "publish", "--pr", "7", "--sha", "abc", "--base", "main",
             "--results", results, "--run-url", "url"],
        ):
            review_bot.main()
        self.assertEqual(publish.call_args.args[:3], (7, "abc", "main"))
        self.assertFalse(publish.call_args.args[5])


class ApprovalTests(unittest.TestCase):
    clean = Result("cubic", Status.COMPLETED)
    skipped = Result("cubic", Status.SKIPPED)

    code = [{"filename": "src/a.rs"}]
    tests = [{"filename": "tests/src/a.rs"}, {"filename": "app/src/test/kotlin/ATest.kt"}]

    def test_skipped_reviewer_does_not_block_approval(self):
        self.assertTrue(approval_reason([self.clean, self.skipped], self.code))

    def test_findings_or_failures_block_approval(self):
        found = Result("cubic", Status.COMPLETED, [finding()])
        failed = Result("cubic", Status.FAILED)
        for files in (self.code, self.tests):
            self.assertIsNone(approval_reason([self.clean, self.skipped, found], files))
            self.assertIsNone(approval_reason([self.clean, self.skipped, failed], files))

    def test_without_a_review_only_tests_are_approved(self):
        self.assertIn("Only tests", approval_reason([self.skipped], self.tests))
        self.assertIsNone(approval_reason([self.skipped], self.code))
        self.assertIsNone(approval_reason([self.skipped], self.tests + self.code))

    def test_only_directories_mark_a_test(self):
        self.assertFalse(only_tests([]))
        self.assertFalse(only_tests([{"filename": "src/tests"}]))
        self.assertFalse(only_tests([{"filename": "src/latest/a.rs"}]))
        self.assertFalse(only_tests([{"filename": "tests/a.rs", "previous_filename": "src/a.rs"}]))

    def update(self, reason, reviews):
        calls = []

        def fake(*args, body=None):
            calls.append((args, body))
            return json.dumps([reviews]) if "--paginate" in args else ""

        with mock.patch.object(review_bot, "gh_api", fake):
            review_bot.update_approval(7, "abc", reason)
        return calls[1:]

    def approval(self, sha, login=review_bot.BOT_LOGIN):
        return {"id": 5, "user": {"login": login}, "state": "APPROVED", "commit_id": sha}

    def test_clean_run_approves_the_head(self):
        [(args, body)] = self.update("clean", [self.approval("older")])
        self.assertIn(f"repos/{review_bot.REPO}/pulls/7/reviews", args)
        self.assertEqual((body["event"], body["commit_id"]), ("APPROVE", "abc"))
        self.assertEqual(body["body"], "clean")

    def test_rerun_on_an_approved_head_does_not_approve_twice(self):
        self.assertEqual(self.update("clean", [self.approval("abc")]), [])

    def test_unclean_run_dismisses_only_the_bot_approvals(self):
        [(args, body)] = self.update(None, [self.approval("older"), self.approval("x", "someone")])
        self.assertIn(f"repos/{review_bot.REPO}/pulls/7/reviews/5/dismissals", args)
        self.assertIn("abc", body["message"])

    def load(self, *results):
        with tempfile.TemporaryDirectory() as directory:
            for result in results:
                path = Path(directory) / f"{result.reviewer}.json"
                path.write_text(json.dumps(dataclasses.asdict(result)))
            return review_bot.load_results(Path(directory))

    def test_status_survives_the_result_artifact(self):
        results = self.load(self.clean)
        self.assertEqual([r.status for r in results], [Status.COMPLETED])
        self.assertTrue(approval_reason(results, self.code))

    def test_missing_result_artifact_is_a_failure(self):
        results = self.load()
        self.assertEqual([r.status for r in results], [Status.FAILED])
        self.assertIsNone(approval_reason(results, self.tests))


class SettleTests(unittest.TestCase):
    found = Result("cubic", Status.COMPLETED, [finding()])
    key = inline_key("cubic", finding())

    def thread(self, key=None, resolved=True, replier="writer", kind="User", login="github-actions"):
        def comment(body, typename, login):
            return {"body": body, "author": {"__typename": typename, "login": login}}

        first = comment(f"text\n<!-- review-bot:{key or self.key} -->", "Bot", login)
        replies = [comment("False, because...", kind, replier)] if replier else []
        return {"isResolved": resolved, "comments": {"nodes": [first, *replies]}}

    def settle(self, threads, results=None, sha="abc", head="abc"):
        comment = {"id": 42, "user": {"login": review_bot.BOT_LOGIN},
                   "body": render(results or [self.found], sha, "main", "url")}
        page = {"data": {"repository": {"pullRequest": {"reviewThreads": {"nodes": threads}}}}}
        writes = []

        def fake(*args, body=None):
            if body:
                writes.append((args, body))
                return ""
            if args[0] == "graphql":
                return json.dumps([page])
            if args[0].endswith("/permission"):
                return json.dumps({"permission": "write" if "/writer/" in args[0] else "read"})
            if args[0].endswith("/pulls/7"):
                return json.dumps({"head": {"sha": head}})
            return json.dumps([[comment] if "/issues/" in args[-1] else []])

        with mock.patch.object(review_bot, "gh_api", fake):
            settled = review_bot.settle(7, "abc")
        self.assertEqual(bool(writes), settled)
        return writes

    def test_answered_and_resolved_findings_approve_the_head_and_pass_the_gate(self):
        [(_, review), (args, comment)] = self.settle([self.thread()])
        self.assertEqual((review["event"], review["commit_id"]), ("APPROVE", "abc"))
        self.assertIn(f"repos/{review_bot.REPO}/issues/comments/42", args)
        self.assertEqual(review_bot.VERDICT.search(comment["body"]).groups(), ("abc", "pass"))

    def test_open_or_unanswered_threads_need_a_review(self):
        self.assertFalse(self.settle([self.thread(resolved=False)]))
        self.assertFalse(self.settle([self.thread(replier=None)]))
        # A thread of an earlier review that is still open counts too.
        self.assertFalse(self.settle([self.thread(), self.thread(key="0" * 16, resolved=False)]))

    def test_only_a_person_with_write_access_can_answer(self):
        self.assertFalse(self.settle([self.thread(replier="reader")]))
        self.assertFalse(self.settle([self.thread(kind="Bot")]))

    def test_a_push_in_the_meantime_is_not_approved(self):
        self.assertFalse(self.settle([self.thread()], head="newer"))

    def test_a_thread_of_someone_else_does_not_count(self):
        self.assertFalse(self.settle([self.thread(login="another-app")]))

    def test_a_finding_without_a_thread_needs_a_review(self):
        outside = Result("cubic", Status.COMPLETED, [finding(), Finding("minor", "b.rs", None, "t", "b")])
        self.assertFalse(self.settle([self.thread()], [outside]))

    def test_other_commits_failures_and_clean_reviews_are_not_settled(self):
        self.assertFalse(self.settle([self.thread()], sha="def"))
        self.assertFalse(self.settle([self.thread()], [Result("cubic", Status.FAILED, [finding()])]))
        self.assertFalse(self.settle([self.thread()], [Result("cubic", Status.COMPLETED)]))


class GateTests(unittest.TestCase):
    def comment(self, sha, verdict):
        return {"id": 1, "user": {"login": review_bot.BOT_LOGIN},
                "body": f"{review_bot.MARKER}\n<!-- review-bot-verdict:{sha}:{verdict} -->"}

    def pr(self, sha="abc", draft=False, repo=review_bot.REPO, state="open"):
        return {"head": {"sha": sha, "repo": {"full_name": repo}}, "draft": draft, "state": state}

    def gate(self, prs, comments, keep_waiting=False):
        prs, comments = iter(prs), iter(comments)

        def fake(*args, body=None):
            return json.dumps([next(comments)]) if "--paginate" in args else json.dumps(next(prs))

        with mock.patch.object(review_bot, "gh_api", fake), mock.patch.object(review_bot.time, "sleep"):
            return review_bot.gate(7, "abc", keep_waiting)

    def test_findings_or_failures_block_and_skips_do_not(self):
        self.assertTrue(review_bot.builds_may_run([Result("cubic", Status.SKIPPED)]))
        self.assertFalse(review_bot.builds_may_run([Result("cubic", Status.COMPLETED, [finding()])]))
        self.assertFalse(review_bot.builds_may_run([Result("cubic", Status.FAILED)]))

    def test_comment_carries_the_verdict_for_its_sha(self):
        comment = render([Result("cubic", Status.COMPLETED, [finding()])], "abc", "main", "url")
        self.assertIn("<!-- review-bot-verdict:abc:block -->", comment)

    def test_waits_for_the_verdict_on_its_own_sha(self):
        self.assertTrue(self.gate([self.pr()] * 3, [[], [self.comment("old", "pass")], [self.comment("abc", "pass")]]))

    def test_block_verdict_fails(self):
        self.assertFalse(self.gate([self.pr()], [[self.comment("abc", "block")]]))

    def test_keep_waiting_holds_through_a_block_until_a_pass(self):
        block, ok = [self.comment("abc", "block")], [self.comment("abc", "pass")]
        self.assertTrue(self.gate([self.pr()] * 3, [block, block, ok], keep_waiting=True))

    def test_keep_waiting_still_fails_when_the_commit_is_superseded(self):
        self.assertFalse(self.gate([self.pr(), self.pr("newer")], [[self.comment("abc", "block")]], keep_waiting=True))

    def test_closed_pr_fails_immediately_even_when_keep_waiting(self):
        self.assertFalse(self.gate([self.pr(state="closed")], [], keep_waiting=True))

    def test_superseded_commit_fails(self):
        self.assertFalse(self.gate([self.pr("newer")], []))

    def test_drafts_and_forks_build_without_review(self):
        self.assertTrue(self.gate([self.pr(draft=True)], []))
        self.assertTrue(self.gate([self.pr(repo="someone/fork")], []))

    def rerun(self, verdict, runs, jobs):
        calls = []

        def fake(*args, body=None):
            calls.append(args)
            path = args[-1]
            if path.endswith("/pulls/7"):
                return json.dumps({"head": {"sha": "abc"}})
            if "/comments" in path:
                return json.dumps([[self.comment("abc", verdict)]])
            if "/runs?" in path:
                return json.dumps({"workflow_runs": runs})
            if path.endswith("?filter=latest"):
                return json.dumps({"jobs": jobs[int(path.split("/")[-2])]})
            return ""

        with mock.patch.object(review_bot, "gh_api", fake):
            review_bot.rerun_builds(7)
        return [c[-1].split("/")[-2] for c in calls if "POST" in c]

    def test_rerun_only_the_newest_gate_failures_on_a_passing_head(self):
        gate = f"{review_bot.GATE_JOB} / wait"
        runs = [
            {"id": 1, "workflow_id": 10, "name": "Android", "conclusion": "failure"},
            {"id": 2, "workflow_id": 20, "name": "iOS", "conclusion": "failure"},
            {"id": 3, "workflow_id": 30, "name": "Rust", "conclusion": "timed_out"},
            {"id": 4, "workflow_id": 40, "name": "Docs", "conclusion": "success"},
            {"id": 5, "workflow_id": 40, "name": "Docs", "conclusion": "failure"},
        ]
        jobs = {
            1: [{"name": gate, "conclusion": "failure"}],
            2: [{"name": gate, "conclusion": "success"}, {"name": "build", "conclusion": "failure"}],
            3: [{"name": gate, "conclusion": "timed_out"}],
            5: [{"name": gate, "conclusion": "failure"}],
        }
        self.assertEqual(self.rerun("pass", runs, jobs), ["1", "3"])

    def test_blocked_head_reruns_nothing(self):
        self.assertEqual(self.rerun("block", [], {}), [])


class InstallTests(unittest.TestCase):
    def test_retries_until_the_installer_succeeds(self):
        failure = subprocess.CalledProcessError(1, "bash")
        with mock.patch("subprocess.run", side_effect=[failure, failure, None]) as run, \
                mock.patch("time.sleep"):
            review_bot.install("script")
        self.assertEqual(run.call_count, 3)

    def test_a_failed_download_in_a_pipe_fails_the_install(self):
        with mock.patch("time.sleep"), self.assertRaises(subprocess.CalledProcessError), \
                mock.patch.object(review_bot, "INSTALL_ATTEMPTS", 1):
            review_bot.install("false | true")

    def test_raises_after_the_last_attempt(self):
        failure = subprocess.CalledProcessError(1, "bash")
        with mock.patch("subprocess.run", side_effect=failure) as run, mock.patch("time.sleep"):
            with self.assertRaises(subprocess.CalledProcessError):
                review_bot.install("script")
        self.assertEqual(run.call_count, review_bot.INSTALL_ATTEMPTS)


class InstallCliTests(unittest.TestCase):
    def setUp(self):
        self.home = tempfile.TemporaryDirectory()
        self.addCleanup(self.home.cleanup)
        env = {"HOME": self.home.name, "REVIEW_BOT_CLI_CACHE": f"{self.home.name}/cache"}
        patcher = mock.patch.dict(os.environ, env)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.bin = Path(self.home.name) / ".local/bin"

    def test_falls_back_to_the_cached_binary(self):
        cache = Path(self.home.name) / "cache"
        cache.mkdir()
        (cache / "tool").write_text("cached")
        failure = subprocess.CalledProcessError(1, "bash")
        with mock.patch.object(review_bot, "install", side_effect=failure):
            review_bot.install_cli("tool", "script")
        self.assertEqual((self.bin / "tool").read_text(), "cached")

    def test_fails_without_a_cached_binary(self):
        failure = subprocess.CalledProcessError(1, "bash")
        with mock.patch.object(review_bot, "install", side_effect=failure), \
                self.assertRaises(subprocess.CalledProcessError):
            review_bot.install_cli("tool", "script")

    def test_caches_a_fresh_install(self):
        def fake_install(script):
            (self.bin / "tool").write_text("fresh")

        output = Path(self.home.name) / "output"
        with mock.patch.object(review_bot, "install", side_effect=fake_install), \
                mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}):
            review_bot.install_cli("tool", "script")
        self.assertEqual((Path(self.home.name) / "cache/tool").read_text(), "fresh")
        self.assertIn("cli_installed=true", output.read_text())

    def test_skips_cache_update_when_installed_binary_is_unchanged(self):
        cache = Path(self.home.name) / "cache"
        cache.mkdir()
        cached = cache / "tool"
        cached.write_text("same")
        os.utime(cached, (1, 1))

        def fake_install(script):
            (self.bin / "tool").write_text("same")

        output = Path(self.home.name) / "output"
        with mock.patch.object(review_bot, "install", side_effect=fake_install), \
                mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}):
            review_bot.install_cli("tool", "script")
        self.assertEqual(cached.stat().st_mtime, 1)
        self.assertFalse(output.exists())

    def test_updates_cache_when_installed_binary_changes(self):
        cache = Path(self.home.name) / "cache"
        cache.mkdir()
        (cache / "tool").write_text("old")

        def fake_install(script):
            (self.bin / "tool").write_text("new")

        output = Path(self.home.name) / "output"
        with mock.patch.object(review_bot, "install", side_effect=fake_install), \
                mock.patch.dict(os.environ, {"GITHUB_OUTPUT": str(output)}):
            review_bot.install_cli("tool", "script")
        self.assertEqual((cache / "tool").read_text(), "new")
        self.assertIn("cli_installed=true", output.read_text())


class RunReviewTests(unittest.TestCase):
    def test_timeout_returns_failed_result(self):
        timeout = subprocess.TimeoutExpired(
            cmd=["cubic"],
            timeout=review_bot.REVIEW_TIMEOUT_SECONDS,
            output=b"partial stdout",
            stderr=b"partial stderr",
        )
        with mock.patch.dict(os.environ, {"PATH": ""}, clear=True), \
                mock.patch("shutil.which", return_value="/usr/bin/cubic"), \
                mock.patch("subprocess.run", side_effect=timeout) as run:
            result = review_bot.run_review("cubic", "main")
        self.assertEqual(result, Result("cubic", Status.FAILED, note="Timed out."))
        self.assertEqual(run.call_args.kwargs["timeout"], review_bot.REVIEW_TIMEOUT_SECONDS)


if __name__ == "__main__":
    unittest.main()
