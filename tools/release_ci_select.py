"""Select and verify a green main-push CI run using read-only GitHub endpoints."""

from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess
import sys


CI_PATH = ".github/workflows/ci.yml"
# Main pushes force the Linux matrix, so the fixture job must pass with it.
REQUIRED = {"changes", "docs", "public VAD wav fixture", "windows-checks", "windows-integration", "CI Gate"}
REQUIRED_FOLDED = {"changes", "quick-checks", "public VAD wav fixture", "CI Gate"}
# Jobs introduced after the runs this selector may pick: a run from before the
# introducing commit cannot list them, so requiring their presence would make
# the introducing PR/commit unselectable (no bootstrap). When such a job does
# run it is still required to pass: unknown/new jobs are never skipped over.
REQUIRED_IF_PRESENT = {"windows-asr-msvc"}
CONDITIONAL = {"relay", "tools"}
PULL_REQUEST_ONLY = {"rust-comments"}
WINDOWS_SHARDS = {
    "windows (library-asr)", "windows (ui-asr)", "windows (admission-stress)",
    "windows (baseline-pipeline)", "windows-coverage",
}
WINDOWS_FOLDED_SHARDS = {
    "windows (library-asr)", "windows (ui-asr)", "windows (admission-stress)",
    "windows (baseline-pipeline)", "windows (checks)", "windows (integration)",
    "windows (ui-kit)",
}
LINUX_SHARDS = {"linux (stable-asr)", "linux (dev-asr)", "linux (baseline)", "linux-coverage"}
LINUX_FOLDED_SHARDS = {"linux (stable-asr)", "linux (dev-asr)", "linux (baseline)"}
PLATFORM_TOPOLOGIES = (
    {"linux", "windows"},
    {"linux"} | WINDOWS_SHARDS,
    LINUX_SHARDS | WINDOWS_SHARDS,
)
FOLDED_TOPOLOGIES = (
    LINUX_FOLDED_SHARDS | WINDOWS_FOLDED_SHARDS,
)
RUN_FIELDS = ("id", "run_attempt", "run_number", "head_sha")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def positive_int(value):
    return type(value) is int and value > 0


def full_sha(value):
    return isinstance(value, str) and re.fullmatch(r"[0-9a-f]{40}", value) is not None


def github_get(endpoint, *, paginate=False):
    args = ["gh", "api", "--method", "GET", endpoint]
    if paginate:
        args.extend(["--paginate", "--slurp"])
    return json.loads(subprocess.check_output(args, encoding="utf-8"))


def collect(get, endpoint, key):
    return [item for page in get(endpoint, paginate=True) for item in page[key]]


def run_identity(run):
    return tuple(run.get(field) for field in RUN_FIELDS)


def green_run(run, workflow_id, repository, repo_id):
    repos = [run.get(key) or {} for key in ("repository", "head_repository")]
    return (
        run.get("workflow_id") == workflow_id
        and run.get("path") == CI_PATH
        and run.get("event") == "push"
        and run.get("head_branch") == "main"
        and run.get("status") == "completed"
        and run.get("conclusion") == "success"
        and all(repo.get("id") == repo_id and repo.get("full_name", "").lower() == repository.lower()
                for repo in repos)
        and all(positive_int(run.get(key)) for key in RUN_FIELDS[:3])
        and full_sha(run.get("head_sha"))
    )


KNOWN_JOB_NAMES = (
    REQUIRED | REQUIRED_FOLDED | CONDITIONAL | PULL_REQUEST_ONLY
    | {"linux", "windows"} | WINDOWS_SHARDS | WINDOWS_FOLDED_SHARDS
    | LINUX_SHARDS | LINUX_FOLDED_SHARDS
)
VALID_JOB_SETS = (
    tuple(REQUIRED | CONDITIONAL | platform for platform in PLATFORM_TOPOLOGIES)
    + tuple(REQUIRED_FOLDED | CONDITIONAL | platform for platform in FOLDED_TOPOLOGIES)
)


def verify_jobs(jobs, run_id, attempt, sha):
    names = Counter(job["name"] for job in jobs)
    # Pull-request-only jobs may be absent: main runs made before the job existed never list it.
    pr_only = Counter({name: count for name, count in names.items() if name in PULL_REQUEST_ONLY})
    known = Counter({name: count for name, count in names.items() if name in KNOWN_JOB_NAMES})
    # Unknown/new jobs (including REQUIRED_IF_PRESENT) may be absent on runs
    # predating their introduction, but when present they run exactly once
    # and must pass below: fail-closed, never skipped.
    new_jobs = {name: count for name, count in names.items() if name not in KNOWN_JOB_NAMES}
    require(max(pr_only.values(), default=0) <= 1
            and all(new_jobs.get(name, 1) == 1 for name in REQUIRED_IF_PRESENT)
            and all(count == 1 for count in new_jobs.values())
            and any(known - pr_only == Counter(expected) for expected in VALID_JOB_SETS),
            "CI run has a missing, duplicate or unexpected job")
    for job in jobs:
        name = job["name"]
        require((job.get("run_id"), job.get("run_attempt"), job.get("head_sha"), job.get("status"))
                == (run_id, attempt, sha, "completed"), f"{name} is not from the completed selected attempt")
        allowed = ({"success", "skipped"} if name in CONDITIONAL else
                   {"skipped"} if name in PULL_REQUEST_ONLY else {"success"})
        require(job.get("conclusion") in allowed, f"{name} did not pass")


def verify_ancestry(get, repo, sha):
    ref = get(f"{repo}/git/ref/heads/main")
    commit = ref.get("object", {})
    main_sha = commit.get("sha")
    require(ref.get("ref") == "refs/heads/main" and commit.get("type") == "commit" and full_sha(main_sha),
            "could not resolve main to a commit")
    comparison = get(f"{repo}/compare/{sha}...{main_sha}?per_page=1")
    require(comparison.get("status") in {"identical", "ahead"}
            and comparison.get("merge_base_commit", {}).get("sha") == sha,
            "selected CI commit is no longer on main")
    return main_sha


def select(get, repository, repo_id):
    repo = f"repos/{repository}"
    workflow = get(f"{repo}/actions/workflows/ci.yml")
    workflow_id = workflow.get("id")
    require(workflow.get("path") == CI_PATH and positive_int(workflow_id), "could not resolve the CI workflow")
    query = f"{repo}/actions/workflows/{workflow_id}/runs?branch=main&event=push&status=success&per_page=100"

    def green(run):
        return green_run(run, workflow_id, repository, repo_id)

    listed = [run for run in collect(get, query, "workflow_runs") if green(run)]
    require(listed, "no successful main-push CI candidate")
    latest_number = max(run["run_number"] for run in listed)
    latest = {run_identity(run) for run in listed if run["run_number"] == latest_number}
    require(len(latest) == 1, "ambiguous newest main-push CI run")
    run_id, attempt, run_number, sha = identity = latest.pop()

    run_path = f"{repo}/actions/runs/{run_id}"
    attempt_path = f"{run_path}/attempts/{attempt}"
    for endpoint in (run_path, attempt_path):
        run = get(endpoint)
        require(green(run) and run_identity(run) == identity, "selected CI run or attempt changed or is not green")
    jobs = collect(get, f"{attempt_path}/jobs?per_page=100", "jobs")
    verify_jobs(jobs, run_id, attempt, sha)
    main_sha = verify_ancestry(get, repo, sha)
    run = get(run_path)
    require(green(run) and run_identity(run) == identity, "selected CI run or attempt changed or is not green")
    return dict(run_id=run_id, attempt=attempt, run_number=run_number, sha=sha, main_sha=main_sha)


def main():
    repository = os.environ["GITHUB_REPOSITORY"]
    repo_id = int(os.environ["GITHUB_REPOSITORY_ID"])
    chosen = select(github_get, repository, repo_id)
    with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
        for key, value in chosen.items():
            print(f"{key}={value}", file=output)
    with Path(os.environ["GITHUB_STEP_SUMMARY"]).open("a", encoding="utf-8") as summary:
        print("### Verified main CI candidate\n", file=summary)
        print("Run {run_id} (attempt {attempt}, run number {run_number})".format(**chosen), file=summary)
        print("\nSelected commit: `{sha}`\n\nMain at ancestry check: `{main_sha}`".format(**chosen), file=summary)


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Select green CI run: {error}")
