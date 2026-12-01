"""Check the cache and concurrency policy in the CI workflow."""

import argparse
from copy import deepcopy
from pathlib import Path
import re

import yaml


MAIN_PUSH = "github.event_name == 'push' && github.ref == 'refs/heads/main'"
PR_CANCEL = "${{ github.event_name == 'pull_request' }}"
QUEUE = "${{ github.event_name == 'push' && 'max' || 'single' }}"
SAVE_IF = f"success() && {MAIN_PUSH} && steps.cargo-cache.outputs.cache-hit != 'true'"
SAVE_KEY = "${{ steps.cargo-cache.outputs.cache-primary-key }}"
FIXTURE_JOB = "vad-wav"
FIXTURE_ID = "vad-wav-cache"
FIXTURE_SAVE_IF = f"success() && {MAIN_PUSH} && steps.vad-wav-cache.outputs.cache-hit != 'true'"
FIXTURE_SAVE_KEY = "${{ steps.vad-wav-cache.outputs.cache-primary-key }}"
FIXTURE_PATH = "target/l1-fixtures/test_silero_vad.${{ env.VAD_WAV_SHA256 }}.wav"
FIXTURE_KEY = "vad-test-wav-${{ env.VAD_WAV_SHA256 }}"
RESTORE = "actions/cache/restore"
SAVE = "actions/cache/save"
CARGO_JOBS = {"linux", "windows", "windows-checks", "windows-integration"}
RESTORE_ONLY = {"linux", "windows"}
PATHS = [
    "~/.cargo/registry",
    "~/.cargo/git",
    "target/${{ env.CARGO_BUILD_TARGET }}/debug/*",
    "!target/${{ env.CARGO_BUILD_TARGET }}/debug/incremental",
    "target/debug/*",
    "!target/debug/incremental",
]
SETUP_CACHE_INPUTS = {
    "msys2/setup-msys2": ("cache", "${{ " + MAIN_PUSH + " }}"),
    "oven-sh/setup-bun": ("no-cache", "${{ !(" + MAIN_PUSH + ") }}"),
}


class WorkflowLoader(yaml.BaseLoader):
    """Keep GitHub's 'on' key as a string and reject ambiguous mappings."""

    def construct_mapping(self, node, deep=False):
        mapping = super().construct_mapping(node, deep=deep)
        if len(mapping) != len(node.value):
            raise yaml.YAMLError(f"duplicate key at {node.start_mark}")
        return mapping


def require(condition, message):
    if not condition:
        raise ValueError(message)


def action(step):
    return step.get("uses", "").partition("@")[0].lower()


def action_steps(job, name):
    return [step for step in job.get("steps", []) if action(step) == name]


def expression(value):
    value = value.strip()
    if value.startswith("${{") and value.endswith("}}"):
        value = value[3:-2]
    return " ".join(value.split())


def key_dimensions(runner_label):
    return [
        "${{ env.CARGO_CACHE_SCHEMA }}",
        "${{ runner.os }}",
        "${{ runner.arch }}",
        runner_label,
        "${{ env.CARGO_BUILD_TARGET }}",
        "${{ github.job }}",
        "${{ steps.rust.outputs.cachekey }}",
        "${{ hashFiles('Cargo.lock', '**/Cargo.toml', '.cargo/config.toml') }}",
    ]


def check_cargo_job(job_id, job):
    restores = action_steps(job, RESTORE)
    saves = action_steps(job, SAVE)
    require(len(restores) == 1, f"{job_id}: expected one Cargo restore")
    if job_id in RESTORE_ONLY:
        require(not saves, f"{job_id} shards must be restore-only")
    else:
        require(len(saves) == 1, f"{job_id}: expected one Cargo save")
    restore = restores[0]
    require(restore.get("id") == "cargo-cache", f"{job_id}: unexpected Cargo restore ID")
    for save in saves:
        require(job["steps"].index(restore) < job["steps"].index(save),
                f"{job_id}: restore must run before save")
        require(expression(save.get("if", "")) == SAVE_IF,
                f"{job_id}: cache save must require a successful main push and a miss")
        require(save.get("with", {}).get("key") == SAVE_KEY, f"{job_id}: save must use the primary restore key")
    require(restore.get("with", {}).get("key") == "-".join(key_dimensions(job["runs-on"])),
            f"{job_id}: cache key must include schema, runner, target, job, toolchain, manifests and config")
    require(job.get("env", {}).get("CARGO_BUILD_TARGET"), f"{job_id}: build target must be set")
    require("CARGO_CACHE_SCHEMA" not in job.get("env", {}), f"{job_id}: cache schema must come from the workflow")
    rust = [step for step in action_steps(job, "dtolnay/rust-toolchain") if step.get("id") == "rust"]
    require(len(rust) == 1 and job["steps"].index(rust[0]) < job["steps"].index(restore),
            f"{job_id}: restore must use the installed Rust toolchain's cache key")

    for step in restores + saves:
        settings = step.get("with", {})
        require(settings.get("path", "").splitlines() == PATHS, f"{job_id}: cache paths must exclude incremental directories")
        require(not settings.get("restore-keys") and settings.get("enableCrossOsArchive", "false") == "false",
                f"{job_id}: cache lookup must stay within the compatibility key and platform")
        require(not {"CARGO_CACHE_SCHEMA", "CARGO_BUILD_TARGET"}.intersection(step.get("env", {})),
                f"{job_id}: cache steps must inherit the schema and build target")


def check_fixture_job(job):
    restores = action_steps(job, RESTORE)
    saves = action_steps(job, SAVE)
    require(len(restores) == 1, f"{FIXTURE_JOB}: expected one VAD wav cache restore")
    require(len(saves) == 1, f"{FIXTURE_JOB}: expected one VAD wav cache save")
    restore = restores[0]
    save = saves[0]
    require(restore.get("id") == FIXTURE_ID, f"{FIXTURE_JOB}: unexpected VAD wav cache restore ID")
    require(job["steps"].index(restore) < job["steps"].index(save),
            f"{FIXTURE_JOB}: cache restore must run before save")
    require(restore.get("with", {}).get("key") == FIXTURE_KEY,
            f"{FIXTURE_JOB}: cache key must use the pinned wav hash")
    require(expression(save.get("if", "")) == FIXTURE_SAVE_IF,
            f"{FIXTURE_JOB}: cache save must require a successful main push and a miss")
    require(save.get("with", {}).get("key") == FIXTURE_SAVE_KEY,
            f"{FIXTURE_JOB}: cache save must use the primary restore key")
    for step in restores + saves:
        settings = step.get("with", {})
        require(settings.get("path") == FIXTURE_PATH,
                f"{FIXTURE_JOB}: cache path must be the hash-named wav")
        require(not settings.get("restore-keys") and settings.get("enableCrossOsArchive", "false") == "false",
                f"{FIXTURE_JOB}: cache lookup must stay within the exact pinned hash")

    fetch = [step for step in job.get("steps", []) if step.get("name") == "Fetch and verify public VAD wav"]
    verify = [step for step in job.get("steps", []) if step.get("name") == "Verify cached public VAD wav"]
    require(len(fetch) == 1 and len(verify) == 1, f"{FIXTURE_JOB}: expected cache verify and fetch steps")
    require(expression(verify[0].get("if", "")) == f"steps.{FIXTURE_ID}.outputs.cache-hit == 'true'",
            f"{FIXTURE_JOB}: cached wav must be verified on a hit")
    require(expression(fetch[0].get("if", "")) == f"steps.{FIXTURE_ID}.outputs.cache-hit != 'true'",
            f"{FIXTURE_JOB}: wav download must not run on a cache hit")


def check(workflow):
    triggers = workflow.get("on", {})
    require(set(triggers) == {"push", "pull_request"} and triggers["push"].get("branches") == ["main"],
            "CI triggers must remain pull requests and main pushes")
    concurrency = workflow.get("concurrency", {})
    require(concurrency.get("group") == "ci-${{ github.ref }}", "CI must keep one concurrency group per ref")
    require(concurrency.get("cancel-in-progress") == PR_CANCEL, "only pull requests may cancel running CI")
    require(concurrency.get("queue") == QUEUE, "main must keep the max pending queue and pull requests the single queue")
    require(re.fullmatch(r"v[1-9][0-9]*", workflow.get("env", {}).get("CARGO_CACHE_SCHEMA", "")),
            "CI must define a versioned Cargo cache schema")

    jobs = workflow["jobs"]
    require(CARGO_JOBS <= jobs.keys(), "expected all Cargo cache jobs")
    for job_id, job in jobs.items():
        for step in job.get("steps", []):
            name = action(step)
            settings = step.get("with", {})
            if name in SETUP_CACHE_INPUTS:
                key, expected = SETUP_CACHE_INPUTS[name]
                require(settings.get(key) == expected, f"{job_id}: {name} caching must be main-push-only")
            if name == "actions/cache" or name.startswith("actions/cache/"):
                require(job_id in CARGO_JOBS | {FIXTURE_JOB} and name in {RESTORE, SAVE},
                        f"{job_id}: unexpected cache action {name}; combined restore/save can write on PRs")
        if job_id in CARGO_JOBS:
            check_cargo_job(job_id, job)
    require(FIXTURE_JOB in jobs, "expected the VAD wav fixture job")
    check_fixture_job(jobs[FIXTURE_JOB])


def self_test(workflow):
    def valid_workflow():
        check(workflow)

    def pr_cache_write(document):
        action_steps(document["jobs"]["windows-checks"], SAVE)[0]["if"] = "success()"

    def add_cache_writer(document, job_id):
        save = deepcopy(action_steps(document["jobs"]["windows-checks"], SAVE)[0])
        document["jobs"][job_id]["steps"].append(save)
        return save

    def main_cancellation(document):
        document["concurrency"]["cancel-in-progress"] = "true"

    def main_queue_replacement(document):
        document["concurrency"]["queue"] = "single"

    def incompatible_restore_fallback(document):
        action_steps(document["jobs"]["linux"], RESTORE)[0]["with"]["restore-keys"] = "v4-"

    def included_incremental_directory(document):
        settings = action_steps(document["jobs"]["windows-checks"], SAVE)[0]["with"]
        settings["path"] = settings["path"].replace("!target/debug/incremental\n", "")

    def rejects(fixture, expected):
        document = deepcopy(workflow)
        fixture(document)
        try:
            check(document)
        except ValueError as error:
            require(expected in str(error), f"{fixture.__name__}: unexpected error: {error}")
        else:
            raise ValueError(f"{fixture.__name__}: contract accepted an invalid workflow")

    valid_workflow()
    rejects(pr_cache_write, "save must require")
    for job_id in sorted(RESTORE_ONLY):
        def second_cache_writer(document):
            add_cache_writer(document, f"{job_id}-coverage")["with"]["key"] = f"shared-{job_id}-cache"

        rejects(second_cache_writer, "unexpected cache action")
        for role in workflow["jobs"][job_id]["strategy"]["matrix"]["shard"]:
            def shard_cache_save(document):
                add_cache_writer(document, job_id)["if"] += f" && matrix.shard == '{role}'"

            rejects(shard_cache_save, f"{job_id} shards must be restore-only")
    rejects(main_cancellation, "only pull requests")
    rejects(main_queue_replacement, "max pending queue")
    rejects(incompatible_restore_fallback, "within the compatibility key")
    rejects(included_incremental_directory, "exclude incremental directories")

    def fixture_pr_cache_write(document):
        action_steps(document["jobs"][FIXTURE_JOB], SAVE)[0]["if"] = "success()"

    def fixture_restore_key(document):
        action_steps(document["jobs"][FIXTURE_JOB], RESTORE)[0]["with"]["key"] = "vad-test-wav"

    def fixture_download_on_hit(document):
        fetch = next(step for step in document["jobs"][FIXTURE_JOB]["steps"]
                     if step.get("name") == "Fetch and verify public VAD wav")
        fetch["if"] = "true"

    rejects(fixture_pr_cache_write, "cache save must require")
    rejects(fixture_restore_key, "cache key must use the pinned wav hash")
    rejects(fixture_download_on_hit, "must not run on a cache hit")

    for job_id, setup in (("relay", "oven-sh/setup-bun"), ("windows", "msys2/setup-msys2")):
        def implicit_cache_write(document):
            step = action_steps(document["jobs"][job_id], setup)[0]
            del step["with"][SETUP_CACHE_INPUTS[setup][0]]

        rejects(implicit_cache_write, "caching must be main-push-only")

    for job_id in sorted(CARGO_JOBS):
        dimensions = key_dimensions(workflow["jobs"][job_id]["runs-on"])
        for index in range(len(dimensions)):
            def missing_key_dimension(document):
                settings = action_steps(document["jobs"][job_id], RESTORE)[0]["with"]
                settings["key"] = "-".join(dimensions[:index] + dimensions[index + 1:])

            rejects(missing_key_dimension, "cache key must include")
    print("CI cache contract fixtures passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workflow", nargs="?", type=Path, default=Path(".github/workflows/ci.yml"))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    try:
        workflow = yaml.load(args.workflow.read_text(encoding="utf-8"), Loader=WorkflowLoader)
        if args.self_test:
            self_test(workflow)
        else:
            check(workflow)
    except (OSError, ValueError, yaml.YAMLError) as error:
        parser.exit(1, f"CI cache contract: {error}\n")
    print("CI cache contract passed")


if __name__ == "__main__":
    main()
