"""Select and verify a green main-push CI run using read-only GitHub endpoints."""

from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess
import sys


CI_PATH = ".github/workflows/ci.yml"
REQUIRED = {"changes", "docs", "windows-checks", "windows-integration", "CI Gate"}
CONDITIONAL = {"relay", "tools", "tools-windows"}
WINDOWS_SHARDS = {
    "windows (library-asr)", "windows (ui-asr)", "windows (admission-stress)",
    "windows (baseline-pipeline)", "windows-coverage",
}
LINUX_SHARDS = {"linux (stable-asr)", "linux (dev-asr)", "linux (baseline)", "linux-coverage"}
PLATFORM_TOPOLOGIES = (
    {"linux", "windows"},
    {"linux"} | WINDOWS_SHARDS,
    LINUX_SHARDS | WINDOWS_SHARDS,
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


def verify_jobs(jobs, run_id, attempt, sha):
    names = Counter(job["name"] for job in jobs)
    require(any(names == Counter(REQUIRED | CONDITIONAL | platform) for platform in PLATFORM_TOPOLOGIES),
            "CI run has a missing, duplicate or unexpected job")
    for job in jobs:
        name = job["name"]
        require((job.get("run_id"), job.get("run_attempt"), job.get("head_sha"), job.get("status"))
                == (run_id, attempt, sha, "completed"), f"{name} is not from the completed selected attempt")
        allowed = {"success", "skipped"} if name in CONDITIONAL else {"success"}
        require(job.get("conclusion") in allowed, f"{name} did not pass")
    # CI Gate validates the path flags; both tools jobs use the same flag.
    results = {job["name"]: job["conclusion"] for job in jobs}
    require(results["tools"] == results["tools-windows"], "tools jobs disagree on the path-based skip")


def main_head(get, repo):
    ref = get(f"{repo}/git/ref/heads/main")
    commit = ref.get("object", {})
    main_sha = commit.get("sha")
    require(ref.get("ref") == "refs/heads/main" and commit.get("type") == "commit" and full_sha(main_sha),
            "could not resolve main to a commit")
    return main_sha


def verify_ancestry(get, repo, sha):
    main_sha = main_head(get, repo)
    comparison = get(f"{repo}/compare/{sha}...{main_sha}?per_page=1")
    require(comparison.get("status") in {"identical", "ahead"}
            and comparison.get("merge_base_commit", {}).get("sha") == sha,
            "selected CI commit is no longer on main")
    return main_sha


def ci_workflow_id(get, repo):
    workflow = get(f"{repo}/actions/workflows/ci.yml")
    workflow_id = workflow.get("id")
    require(workflow.get("path") == CI_PATH and positive_int(workflow_id), "could not resolve the CI workflow")
    return workflow_id


def latest_eligible(get, repository, repo_id, event_run):
    repo = f"repos/{repository}"
    workflow_id = ci_workflow_id(get, repo)
    run_id, attempt, run_number, sha = run_identity(event_run)
    require(all(positive_int(value) for value in (run_id, attempt, run_number)) and full_sha(sha),
            "invalid triggering CI run identity")
    run = get(f"{repo}/actions/runs/{run_id}/attempts/{attempt}")
    require(green_run(run, workflow_id, repository, repo_id) and run_identity(run) == run_identity(event_run),
            "triggering CI attempt is not the expected green main push")

    main_sha = main_head(get, repo)
    if sha == main_sha:
        return True
    pages = get(f"{repo}/compare/{sha}...{main_sha}?per_page=100", paginate=True)
    comparison = pages[0]
    if comparison["status"] in {"behind", "diverged"}:
        print(f"CI commit {sha} is outside current main history.")
        return False
    require(comparison["status"] == "ahead" and comparison["merge_base_commit"]["sha"] == sha,
            "could not verify the triggering CI commit is on main")
    newer = [commit["sha"] for page in pages for commit in page["commits"]]
    require(len(newer) == comparison["ahead_by"] and main_sha in newer and all(map(full_sha, newer)),
            "incomplete comparison with current main")

    # Look up only commits in the comparison. A skipped push may have no run, and
    # neither CI run numbering nor completion order determines commit ancestry.
    query = f"{repo}/actions/workflows/{workflow_id}/runs?branch=main&event=push&status=success&per_page=100"
    for head in reversed(newer):
        runs = collect(get, f"{query}&head_sha={head}", "workflow_runs")
        if any(run["head_sha"] == head and green_run(run, workflow_id, repository, repo_id) for run in runs):
            print(f"Newer main commit {head} already has green CI.")
            return False
    return True


def select(get, repository, repo_id):
    repo = f"repos/{repository}"
    workflow_id = ci_workflow_id(get, repo)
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
    if sys.argv[1:] == ["--latest-admission"]:
        event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
        eligible = latest_eligible(github_get, repository, repo_id, event["workflow_run"])
        with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
            print(f"eligible={str(eligible).lower()}", file=output)
        return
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
    except (IndexError, KeyError, OSError, TypeError, ValueError, subprocess.CalledProcessError) as error:
        sys.exit(f"Select green CI run: {error}")
