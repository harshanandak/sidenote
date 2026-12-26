"""Multi-page API fixtures for the release CI selector."""

from copy import deepcopy
from pathlib import Path
import runpy
import unittest


select = runpy.run_path(str(Path(__file__).with_name("release_ci_select.py")))["select"]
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
    "changes", "docs", "windows-checks", "windows-integration", "windows-asr-msvc", "CI Gate",
    "public VAD wav fixture",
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
                 conclusion="success" if name != "rust-comments" else "skipped")
            for name in (*NAMES, *linux_jobs, *windows_jobs, "relay", "rust-comments", "tools")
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

    def test_pull_request_only_job_may_be_absent_but_not_duplicated_or_run(self):
        api = API()
        for page in api.routes[JOBS, True]:
            page["jobs"] = [job for job in page["jobs"] if job["name"] != "rust-comments"]
        self.assertEqual(api.select()["sha"], SELECTED)
        for problem in ("duplicate", "success"):
            with self.subTest(problem=problem):
                api = API()
                job = next(job for job in api.jobs() if job["name"] == "rust-comments")
                if problem == "duplicate":
                    api.routes[JOBS, True][1]["jobs"].append(dict(job))
                else:
                    job["conclusion"] = "success"
                with self.assertRaises(ValueError):
                    api.select()

    def test_folded_main_push_topology_passes(self):
        api = API(linux_jobs=(), windows_jobs=())
        folded_names = (
            "changes", "quick-checks", "public VAD wav fixture", "windows-asr-msvc", "CI Gate",
            "linux (stable-asr)", "linux (dev-asr)", "linux (baseline)",
            "windows (library-asr)", "windows (ui-asr)", "windows (admission-stress)",
            "windows (baseline-pipeline)", "windows (checks)", "windows (integration)",
            "windows (ui-kit)", "relay", "tools",
        )
        jobs = [
            dict(name=name, run_id=22, run_attempt=1, head_sha=SELECTED, status="completed",
                 conclusion="success")
            for name in folded_names
        ]
        api.routes[JOBS, True] = [dict(jobs=jobs[:8]), dict(jobs=jobs[8:])]
        self.assertEqual(api.select()["sha"], SELECTED)

        for dropped in ("quick-checks", "windows (checks)", "windows (integration)", "windows (ui-kit)", "linux (baseline)"):
            with self.subTest(dropped=dropped):
                api.routes[JOBS, True] = [
                    dict(jobs=[job for job in jobs if job["name"] != dropped])
                ]
                with self.assertRaisesRegex(ValueError, "missing, duplicate or unexpected job"):
                    api.select()

    def test_sharded_windows_run_passes(self):
        self.assertEqual(API(windows_jobs=WINDOWS_SHARDS).select()["sha"], SELECTED)

    def test_sharded_windows_jobs_are_all_required(self):
        self.assert_shard_jobs_required(WINDOWS_SHARDS, lambda jobs: API(windows_jobs=jobs))

    def test_sharded_linux_run_passes(self):
        self.assertEqual(API(linux_jobs=LINUX_SHARDS, windows_jobs=WINDOWS_SHARDS).select()["sha"], SELECTED)

    def test_main_push_requires_public_vad_wav_fixture(self):
        api = API(linux_jobs=LINUX_SHARDS, windows_jobs=WINDOWS_SHARDS)
        for job in api.jobs():
            if job["name"] in {"relay", "tools"}:
                job["conclusion"] = "skipped"
        self.assertEqual(api.select()["sha"], SELECTED)

        fixture = next(job for job in api.jobs() if job["name"] == "public VAD wav fixture")
        fixture["conclusion"] = "skipped"
        with self.assertRaisesRegex(ValueError, "public VAD wav fixture did not pass"):
            api.select()

        for page in api.routes[JOBS, True]:
            page["jobs"] = [job for job in page["jobs"] if job != fixture]
        with self.assertRaisesRegex(ValueError, "missing, duplicate or unexpected job"):
            api.select()

    def test_windows_asr_msvc_required_when_present_but_may_precede_it(self):
        # Bootstrap: main runs predating the job's introduction have no such
        # job and must remain selectable on the introducing PR/commit.
        self.assertEqual(API().select()["sha"], SELECTED)
        api = API()
        for page in api.routes[JOBS, True]:
            page["jobs"] = [existing for existing in page["jobs"] if existing["name"] != "windows-asr-msvc"]
        self.assertEqual(api.select()["sha"], SELECTED)
        # Once the job runs it is fail-closed: skipped, failed or duplicated
        # new jobs are never treated as optional.
        for problem in ("skipped", "failure", "duplicate"):
            with self.subTest(problem=problem):
                api = API()
                job = next(job for job in api.jobs() if job["name"] == "windows-asr-msvc")
                if problem == "duplicate":
                    api.routes[JOBS, True][1]["jobs"].append(dict(job))
                else:
                    job["conclusion"] = problem
                with self.assertRaisesRegex(ValueError, "windows-asr-msvc did not pass|missing, duplicate or unexpected job"):
                    api.select()

    def test_unknown_new_job_required_when_present(self):
        new_job = dict(name="brand-new-check", run_id=22, run_attempt=1, head_sha=SELECTED,
                       status="completed", conclusion="success")
        api = API()
        api.routes[JOBS, True][1]["jobs"].append(dict(new_job))
        self.assertEqual(api.select()["sha"], SELECTED)
        for problem in ("skipped", "failure", "duplicate"):
            with self.subTest(problem=problem):
                api = API()
                job = dict(new_job)
                if problem == "duplicate":
                    api.routes[JOBS, True][1]["jobs"].extend([job, dict(job)])
                else:
                    job["conclusion"] = problem
                    api.routes[JOBS, True][1]["jobs"].append(job)
                with self.assertRaisesRegex(ValueError, "brand-new-check did not pass|missing, duplicate or unexpected job"):
                    api.select()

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
            if job["name"] in {"relay", "tools"}:
                job["conclusion"] = "skipped"
        self.assertEqual(api.select()["sha"], SELECTED)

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


if __name__ == "__main__":
    unittest.main()
