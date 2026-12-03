"""Multi-page API fixtures for the release CI selector."""

from copy import deepcopy
from pathlib import Path
import runpy
import unittest


selector = runpy.run_path(str(Path(__file__).with_name("release_ci_select.py")))
select = selector["select"]
latest_eligible = selector["latest_eligible"]
REPOSITORY = "example/project"
REPO = f"repos/{REPOSITORY}"
WORKFLOW_PATH = ".github/workflows/ci.yml"
WORKFLOW = f"{REPO}/actions/workflows/ci.yml"
QUERY = f"{REPO}/actions/workflows/7/runs?branch=main&event=push&status=success&per_page=100"
RUN = f"{REPO}/actions/runs/22"
ATTEMPT = f"{RUN}/attempts/1"
JOBS = f"{ATTEMPT}/jobs?per_page=100"
REF = f"{REPO}/git/ref/heads/main"
SELECTED = "a" * 40
MAIN = "b" * 40
OLDER = "c" * 40
NAMES = (
    "changes", "docs", "windows-checks", "windows-integration", "CI Gate",
)
WINDOWS_SHARDS = (
    "windows (library-asr)", "windows (ui-asr)", "windows (admission-stress)",
    "windows (baseline-pipeline)", "windows-coverage",
)
LINUX_SHARDS = ("linux (stable-asr)", "linux (dev-asr)", "linux (baseline)", "linux-coverage")


class API:
    def __init__(self, *, linux_jobs=("linux",), windows_jobs=("windows",)):
        repo = dict(id=11, full_name=REPOSITORY)
        latest = dict(id=22, run_number=12, run_attempt=1, head_sha=SELECTED,
                      workflow_id=7, path=WORKFLOW_PATH, event="push", head_branch="main",
                      status="completed", conclusion="success", repository=repo, head_repository=repo,
                      updated_at="2026-02-01T00:00:00Z")
        old = dict(latest, id=21, run_number=11, run_attempt=5, head_sha=OLDER,
                   updated_at="2026-02-02T00:00:00Z")
        jobs = [
            dict(name=name, run_id=22, run_attempt=1, head_sha=SELECTED, status="completed",
                 conclusion="success") for name in (*NAMES, *linux_jobs, *windows_jobs, "relay", "tools", "tools-windows")
        ]
        self.routes = {
            (WORKFLOW, False): dict(id=7, path=WORKFLOW_PATH),
            (QUERY, True): [dict(workflow_runs=[old]), dict(workflow_runs=[deepcopy(latest)])],
            (RUN, False): deepcopy(latest),
            (ATTEMPT, False): deepcopy(latest),
            (JOBS, True): [dict(jobs=jobs[:4]), dict(jobs=jobs[4:])],
            (REF, False): dict(ref="refs/heads/main", object=dict(type="commit", sha=SELECTED)),
            (f"{REPO}/compare/{SELECTED}...{SELECTED}?per_page=1", False):
                dict(status="identical", merge_base_commit=dict(sha=SELECTED)),
        }
        self.calls = []

    def __call__(self, endpoint, *, paginate=False):
        key = (endpoint, paginate)
        self.calls.append(key)
        return self.routes[key]

    def jobs(self):
        return [job for page in self.routes[JOBS, True] for job in page["jobs"]]

    def select(self):
        return select(self, REPOSITORY, 11)


class ReleaseCISelector(unittest.TestCase):
    def test_pagination_and_rerun_order(self):
        api = API()
        expected = dict(run_id=22, run_number=12, attempt=1, sha=SELECTED, main_sha=SELECTED)
        self.assertEqual(api.select(), expected)
        self.assertEqual(api.calls[:5], [(WORKFLOW, False), (QUERY, True), (RUN, False),
                                        (ATTEMPT, False), (JOBS, True)])

    def test_wrong_run_identity(self):
        for key, value in (
            ("repository", {"id": 99, "full_name": "other/project"}),
            ("head_repository", {"id": 99, "full_name": "other/project"}),
            ("event", "pull_request"), ("workflow_id", 8), ("path", ".github/workflows/other.yml"),
            ("head_branch", "topic"), ("head_sha", "short"),
        ):
            with self.subTest(key=key):
                api = API()
                api.routes[RUN, False][key] = value
                with self.assertRaisesRegex(ValueError, "selected CI run or attempt"):
                    api.select()

    def test_bad_gate_and_required_jobs(self):
        for problem in ("gate", "missing", "duplicate", "skipped", "wrong_attempt"):
            with self.subTest(problem=problem):
                api = API()
                if problem == "gate":
                    next(job for job in api.jobs() if job["name"] == "CI Gate")["conclusion"] = "failure"
                elif problem == "missing":
                    api.routes[JOBS, True][0]["jobs"].pop()
                elif problem == "duplicate":
                    api.routes[JOBS, True][1]["jobs"].append(api.jobs()[0])
                elif problem == "skipped":
                    next(job for job in api.jobs() if job["name"] == "linux")["conclusion"] = "skipped"
                else:
                    next(job for job in api.jobs() if job["name"] == "linux")["run_attempt"] = 2
                with self.assertRaises(ValueError):
                    api.select()

    def test_sharded_windows_run_passes(self):
        self.assertEqual(API(windows_jobs=WINDOWS_SHARDS).select()["sha"], SELECTED)

    def test_sharded_windows_jobs_are_all_required(self):
        self.assert_shard_jobs_required(WINDOWS_SHARDS, lambda jobs: API(windows_jobs=jobs))

    def test_sharded_linux_run_passes(self):
        self.assertEqual(API(linux_jobs=LINUX_SHARDS, windows_jobs=WINDOWS_SHARDS).select()["sha"], SELECTED)

    def test_sharded_linux_jobs_are_all_required(self):
        self.assert_shard_jobs_required(LINUX_SHARDS, lambda jobs: API(linux_jobs=jobs, windows_jobs=WINDOWS_SHARDS))
        with self.assertRaisesRegex(ValueError, "missing, duplicate or unexpected job"):
            API(linux_jobs=LINUX_SHARDS).select()

    def assert_shard_jobs_required(self, names, make_api):
        for index, name in enumerate(names):
            with self.subTest(job=name):
                incomplete = tuple(job for job in names if job != name)
                with self.assertRaisesRegex(ValueError, "missing, duplicate or unexpected job"):
                    make_api(incomplete).select()
                for conclusion in ("skipped", "failure", "cancelled"):
                    with self.subTest(conclusion=conclusion):
                        api = make_api(names)
                        job = next(job for job in api.jobs() if job["name"] == name)
                        job["conclusion"] = conclusion
                        with self.assertRaisesRegex(ValueError, "did not pass"):
                            api.select()

                duplicate = names[(index + 1) % len(names)]
                for replacement in (duplicate, "renamed platform job"):
                    with self.subTest(replacement=replacement):
                        api = make_api(names)
                        job = next(job for job in api.jobs() if job["name"] == name)
                        job["name"] = replacement
                        with self.assertRaisesRegex(ValueError, "missing, duplicate or unexpected job"):
                            api.select()

    def test_mixed_windows_topologies_fail(self):
        with self.assertRaisesRegex(ValueError, "missing, duplicate or unexpected job"):
            API(windows_jobs=("windows", *WINDOWS_SHARDS)).select()

    def test_valid_path_skips(self):
        api = API()
        for job in api.jobs():
            if job["name"] in {"relay", "tools", "tools-windows"}:
                job["conclusion"] = "skipped"
        self.assertEqual(api.select()["sha"], SELECTED)
        api.jobs()[-1]["conclusion"] = "success"
        with self.assertRaisesRegex(ValueError, "path-based skip"):
            api.select()

    def test_cancelled_or_changed_attempt(self):
        for endpoint, delta in ((RUN, {"run_attempt": 2}), (ATTEMPT, {"conclusion": "cancelled"}),
                                (ATTEMPT, {"status": "in_progress"})):
            with self.subTest(endpoint=endpoint, delta=delta):
                api = API()
                api.routes[endpoint, False].update(delta)
                with self.assertRaisesRegex(ValueError, "selected CI run or attempt"):
                    api.select()

    def test_rerun_starts_during_verification(self):
        api = API()

        def get(endpoint, *, paginate=False):
            result = api(endpoint, paginate=paginate)
            if endpoint == REF:
                api.routes[RUN, False].update(run_attempt=2, status="in_progress", conclusion=None)
            return result

        with self.assertRaisesRegex(ValueError, "selected CI run or attempt"):
            select(get, REPOSITORY, 11)
        self.assertEqual(api.calls[-1], (RUN, False))

    def test_successful_rerun_uses_only_attempt_two(self):
        attempt_two = f"{RUN}/attempts/2"
        jobs_two = f"{attempt_two}/jobs?per_page=100"
        for reverse_pages in (False, True):
            with self.subTest(reverse_pages=reverse_pages):
                api = API()
                pages = api.routes[QUERY, True]
                pages[1]["workflow_runs"][0]["run_attempt"] = 2
                if reverse_pages:
                    pages.reverse()
                api.routes[RUN, False]["run_attempt"] = 2
                api.routes[attempt_two, False] = deepcopy(api.routes[RUN, False])
                api.routes[jobs_two, True] = deepcopy(api.routes[JOBS, True])
                for page in api.routes[jobs_two, True]:
                    for job in page["jobs"]:
                        job["run_attempt"] = 2
                api.routes[ATTEMPT, False]["conclusion"] = "failure"
                next(job for job in api.jobs() if job["name"] == "CI Gate")["conclusion"] = "failure"
                self.assertEqual(api.select()["attempt"], 2)
                self.assertEqual(api.calls[2:5], [(RUN, False), (attempt_two, False), (jobs_two, True)])
                self.assertNotIn((ATTEMPT, False), api.calls)
                self.assertNotIn((JOBS, True), api.calls)

    def test_removed_ancestry(self):
        api = API()
        api.routes[REF, False]["object"]["sha"] = MAIN
        api.routes[f"{REPO}/compare/{SELECTED}...{MAIN}?per_page=1", False] = dict(
            status="diverged", merge_base_commit=dict(sha=OLDER),
        )
        with self.assertRaisesRegex(ValueError, "no longer on main"):
            api.select()

    def test_no_candidate(self):
        api = API()
        api.routes[QUERY, True][0]["workflow_runs"][0]["conclusion"] = "failure"
        api.routes[QUERY, True][1]["workflow_runs"][0]["head_branch"] = "topic"
        with self.assertRaisesRegex(ValueError, "no successful main-push"):
            api.select()

    def test_moving_main_keeps_frozen_sha(self):
        api = API()
        api.routes[REF, False]["object"]["sha"] = MAIN
        api.routes[f"{REPO}/compare/{SELECTED}...{MAIN}?per_page=1", False] = dict(
            status="ahead", merge_base_commit=dict(sha=SELECTED),
        )
        selected = api.select()
        self.assertEqual((selected["sha"], selected["main_sha"]), (SELECTED, MAIN))
        self.assertEqual(api.calls.count((QUERY, True)), 1)


class LatestAdmission(unittest.TestCase):
    def setUp(self):
        self.api = API()
        self.event = deepcopy(self.api.routes[ATTEMPT, False])
        self.intermediate = "d" * 40
        self.comparison = f"{REPO}/compare/{SELECTED}...{MAIN}?per_page=100"

    def advance_main(self):
        self.api.routes[REF, False]["object"]["sha"] = MAIN
        self.api.routes[self.comparison, True] = [
            dict(status="ahead", merge_base_commit=dict(sha=SELECTED), ahead_by=2,
                 commits=[dict(sha=self.intermediate)]),
            dict(commits=[dict(sha=MAIN)]),
        ]
        for head in (MAIN, self.intermediate):
            self.api.routes[f"{QUERY}&head_sha={head}", True] = [dict(workflow_runs=[])]

    def eligible(self):
        return latest_eligible(self.api, REPOSITORY, 11, self.event)

    def test_green_at_main_head(self):
        self.assertTrue(self.eligible())
        self.assertEqual(self.api.calls, [(WORKFLOW, False), (ATTEMPT, False), (REF, False)])

    def test_moving_main_with_no_newer_green_ci(self):
        self.advance_main()
        cancelled = dict(self.event, id=25, head_sha=MAIN, conclusion="cancelled")
        self.api.routes[f"{QUERY}&head_sha={MAIN}", True][0]["workflow_runs"] = [cancelled]
        self.assertTrue(self.eligible())

    def test_newer_green_commit_between_trigger_and_main(self):
        self.advance_main()
        pages = self.api.routes[f"{QUERY}&head_sha={self.intermediate}", True]
        pages.append(dict(workflow_runs=[dict(self.event, id=23, head_sha=self.intermediate, run_number=10)]))
        self.assertFalse(self.eligible())

    def test_removed_from_main(self):
        self.advance_main()
        self.api.routes[self.comparison, True][0]["status"] = "diverged"
        self.assertFalse(self.eligible())

    def test_incomplete_comparison_is_refused(self):
        self.advance_main()
        self.api.routes[self.comparison, True].pop()
        with self.assertRaisesRegex(ValueError, "incomplete comparison"):
            self.eligible()

    def test_unexpected_triggering_attempt_is_refused(self):
        self.api.routes[ATTEMPT, False]["conclusion"] = "failure"
        with self.assertRaisesRegex(ValueError, "triggering CI attempt"):
            self.eligible()


if __name__ == "__main__":
    unittest.main()
