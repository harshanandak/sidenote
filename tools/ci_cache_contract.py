"""Check the cache and concurrency policy in the CI workflow."""

import argparse
from copy import deepcopy
from pathlib import Path
import re

import yaml


MAIN_PUSH = "github.event_name == 'push' && github.ref == 'refs/heads/main'"
PR_CANCEL = "${{ github.event_name == 'pull_request' }}"
SAVE_IF = f"success() && {MAIN_PUSH} && steps.cargo-cache.outputs.cache-hit != 'true'"
SAVE_KEY = "${{ steps.cargo-cache.outputs.cache-primary-key }}"
FIXTURE_JOB = "vad-wav"
FIXTURE_ID = "vad-wav-cache"
FIXTURE_SAVE_IF = f"success() && {MAIN_PUSH} && steps.vad-wav-cache.outputs.cache-hit != 'true'"
FIXTURE_SAVE_KEY = "${{ steps.vad-wav-cache.outputs.cache-primary-key }}"
FIXTURE_PATH = "target/l1-fixtures/test_silero_vad.${{ env.VAD_WAV_SHA256 }}.wav"
FIXTURE_KEY = "vad-wav-${{ env.VAD_WAV_SHA256 }}"
FIXTURE_ARTIFACT = "vad-test-wav-${{ env.VAD_WAV_SHA256 }}"
FIXTURE_FETCH = "Fetch and verify public VAD wav"
FIXTURE_VERIFY = "Verify cached public VAD wav"
FIXTURE_PUBLISH = "Publish public VAD wav"
SHARD_VERIFY = "Verify public VAD wav fixture"
RESTORE = "actions/cache/restore"
SAVE = "actions/cache/save"
UPLOAD = "actions/upload-artifact"
DOWNLOAD = "actions/download-artifact"
WRITER_SHARDS = {
    "linux": "stable-asr",
    "windows": "library-asr",
}
RESTORE_ONLY = {"windows-checks", "windows-integration", "ui-kit"}
CARGO_JOBS = set(WRITER_SHARDS) | RESTORE_ONLY
WINDOWS_WRITER_JOB = "windows"
PATHS = [
    "~/.cargo/registry",
    "~/.cargo/git",
    "target/${{ env.CARGO_BUILD_TARGET }}/debug/*",
    "!target/${{ env.CARGO_BUILD_TARGET }}/debug/incremental",
    "target/debug/*",
    "!target/debug/incremental",
]
METADATA_WARMUP_COMMANDS = [
    "cargo check --workspace --locked --tests --features dev",
    "cargo clippy --workspace --locked --all-targets --features asr-runtime -- -D warnings",
    "cargo clippy --workspace --locked --all-targets --features dev,asr-runtime -- -D warnings",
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


def require_fatal(step, message):
    value = step.get("continue-on-error")
    if isinstance(value, str):
        value = value.lower()
    require(value in (None, False, "false"), message)


def key_dimensions(runner_label):
    return [
        "${{ env.CARGO_CACHE_SCHEMA }}",
        "${{ runner.os }}",
        "${{ runner.arch }}",
        runner_label,
        "${{ env.CARGO_BUILD_TARGET }}",
        "${{ steps.rust.outputs.cachekey }}",
        "${{ hashFiles('Cargo.lock', '**/Cargo.toml', '.cargo/config.toml') }}",
    ]


def restore_key_prefix(runner_label):
    return "-".join(key_dimensions(runner_label)[:-1]) + "-"


def writer_save_if(job_id):
    return SAVE_IF + f" && matrix.shard == '{WRITER_SHARDS[job_id]}'"


def run_commands(step):
    return [line.strip() for line in step.get("run", "").splitlines() if line.strip()]


def check_cargo_job(job_id, job):
    steps = job.get("steps", [])
    restores = action_steps(job, RESTORE)
    saves = action_steps(job, SAVE)
    require(len(restores) == 1, f"{job_id}: expected one Cargo restore")
    if job_id in WRITER_SHARDS:
        require(len(saves) == 1, f"{job_id}: expected one designated Cargo save")
    else:
        require(not saves, f"{job_id} must be restore-only")
    restore = restores[0]
    require(restore.get("id") == "cargo-cache", f"{job_id}: unexpected Cargo restore ID")
    expected_save_if = writer_save_if(job_id) if job_id in WRITER_SHARDS else ""
    for save in saves:
        require(steps.index(restore) < steps.index(save),
                f"{job_id}: restore must run before save")
        require(expression(save.get("if", "")) == expected_save_if,
                f"{job_id}: cache save must require a successful main push, a miss and the designated writer shard")
        require(save.get("with", {}).get("key") == SAVE_KEY, f"{job_id}: save must use the primary restore key")
        require(steps.index(save) == len(steps) - 1,
                f"{job_id}: cache save must be the final step after the test steps")
    if job_id == WINDOWS_WRITER_JOB:
        warmups = [step for step in steps if run_commands(step) == METADATA_WARMUP_COMMANDS]
        require(len(warmups) == 1, f"{job_id}: expected one Cargo check metadata warm-up step")
        warmup = warmups[0]
        require(expression(warmup.get("if", "")) == expected_save_if,
                f"{job_id}: metadata warm-up must use the writer cache condition")
        require(steps.index(warmup) < steps.index(saves[0]),
                f"{job_id}: cache save must run after the metadata warm-up step")
    restore_settings = restore.get("with", {})
    require(restore_settings.get("key") == "-".join(key_dimensions(job["runs-on"])),
            f"{job_id}: cache key must include schema, runner, target, toolchain, manifests and config")
    require(restore_settings.get("restore-keys") == restore_key_prefix(job["runs-on"]),
            f"{job_id}: restore-keys must be exactly the compatibility prefix")
    require(job.get("env", {}).get("CARGO_BUILD_TARGET"), f"{job_id}: build target must be set")
    require("CARGO_CACHE_SCHEMA" not in job.get("env", {}), f"{job_id}: cache schema must come from the workflow")
    rust = [step for step in action_steps(job, "dtolnay/rust-toolchain") if step.get("id") == "rust"]
    require(len(rust) == 1 and steps.index(rust[0]) < steps.index(restore),
            f"{job_id}: restore must use the installed Rust toolchain's cache key")

    for step in restores + saves:
        settings = step.get("with", {})
        require(settings.get("path", "").splitlines() == PATHS, f"{job_id}: cache paths must exclude incremental directories")
        require(settings.get("enableCrossOsArchive", "false") == "false",
                f"{job_id}: cache lookup must stay within the compatibility key and platform")
        require(not {"CARGO_CACHE_SCHEMA", "CARGO_BUILD_TARGET"}.intersection(step.get("env", {})),
                f"{job_id}: cache steps must inherit the schema and build target")
    for save in saves:
        require("restore-keys" not in save.get("with", {}),
                f"{job_id}: cache save must not use restore-keys")


def cargo_signature(job):
    rust = next(step for step in action_steps(job, "dtolnay/rust-toolchain") if step.get("id") == "rust")
    settings = rust.get("with", {})
    return (job.get("env", {}).get("CARGO_BUILD_TARGET"), settings.get("toolchain"), settings.get("targets"))


def check_cargo_producers(jobs):
    producers = {}
    for job_id in sorted(CARGO_JOBS):
        job = jobs[job_id]
        if action_steps(job, SAVE):
            key = action_steps(job, RESTORE)[0].get("with", {}).get("key")
            producers.setdefault(key, []).append(job_id)
    for job_id in sorted(CARGO_JOBS):
        job = jobs[job_id]
        key = action_steps(job, RESTORE)[0].get("with", {}).get("key")
        compatible = [producer for producer in producers.get(key, [])
                      if cargo_signature(jobs[producer]) == cargo_signature(job)]
        require(compatible, f"{job_id}: cache key has no compatible cache-writer producer")


def check_fixture_job(job):
    steps = job.get("steps", [])
    restores = action_steps(job, RESTORE)
    saves = action_steps(job, SAVE)
    require(len(restores) == 1, f"{FIXTURE_JOB}: expected one VAD wav cache restore")
    require(len(saves) == 1, f"{FIXTURE_JOB}: expected one VAD wav cache save")
    restore = restores[0]
    save = saves[0]
    require(restore.get("id") == FIXTURE_ID, f"{FIXTURE_JOB}: unexpected VAD wav cache restore ID")
    require(steps.index(restore) < steps.index(save),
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
        require("restore-keys" not in settings and settings.get("enableCrossOsArchive", "false") == "false",
                f"{FIXTURE_JOB}: cache lookup must stay within the exact pinned hash")

    fetch = [step for step in steps if step.get("name") == FIXTURE_FETCH]
    verify = [step for step in steps if step.get("name") == FIXTURE_VERIFY]
    publish = [step for step in steps if step.get("name") == FIXTURE_PUBLISH]
    require(len(fetch) == 1 and len(verify) == 1, f"{FIXTURE_JOB}: expected cache verify and fetch steps")
    require(len(publish) == 1 and action(publish[0]) == UPLOAD,
            f"{FIXTURE_JOB}: expected one VAD wav artifact publish step")
    require(publish[0].get("with", {}).get("name") == FIXTURE_ARTIFACT,
            f"{FIXTURE_JOB}: artifact publish must use the pinned wav artifact name")
    require(publish[0].get("with", {}).get("path") == FIXTURE_PATH,
            f"{FIXTURE_JOB}: artifact publish must use the hash-named wav")
    verify_step = verify[0]
    fetch_step = fetch[0]
    publish_step = publish[0]
    require(expression(verify_step.get("if", "")) == f"steps.{FIXTURE_ID}.outputs.cache-hit == 'true'",
            f"{FIXTURE_JOB}: cached wav must be verified on a hit")
    require(expression(fetch_step.get("if", "")) == f"steps.{FIXTURE_ID}.outputs.cache-hit != 'true'",
            f"{FIXTURE_JOB}: wav download must not run on a cache hit")
    require_fatal(verify_step, f"{FIXTURE_JOB}: cached wav verification must fail the job")
    require_fatal(fetch_step, f"{FIXTURE_JOB}: wav fetch verification must fail the job")
    require(steps.index(restore) < steps.index(verify_step),
            f"{FIXTURE_JOB}: cache restore must run before cached wav verification")
    require(steps.index(restore) < steps.index(fetch_step),
            f"{FIXTURE_JOB}: cache restore must run before wav fetch")
    require(steps.index(verify_step) < steps.index(save),
            f"{FIXTURE_JOB}: cached wav verification must run before cache save")
    require(steps.index(fetch_step) < steps.index(save),
            f"{FIXTURE_JOB}: wav fetch verification must run before cache save")
    require(steps.index(verify_step) < steps.index(publish_step),
            f"{FIXTURE_JOB}: cached wav verification must run before artifact publish")
    require(steps.index(fetch_step) < steps.index(publish_step),
            f"{FIXTURE_JOB}: wav fetch verification must run before artifact publish")


def check_linux_fixture(job):
    steps = job.get("steps", [])
    downloads = [step for step in steps
                 if action(step) == DOWNLOAD and step.get("with", {}).get("name") == FIXTURE_ARTIFACT]
    verify = [step for step in steps if step.get("name") == SHARD_VERIFY]
    require(len(downloads) == 1, "linux: expected one VAD wav artifact download")
    require(len(verify) == 1, "linux: expected VAD wav artifact verification")
    require(steps.index(verify[0]) == steps.index(downloads[0]) + 1,
            "linux: VAD wav artifact verification must immediately follow download")
    require(not verify[0].get("if"), "linux: VAD wav artifact verification must be unconditional")
    require_fatal(verify[0], "linux: VAD wav artifact verification must fail the job")
    run = verify[0].get("run", "")
    require("VAD_WAV_SHA256" in run and "hashlib.sha256" in run and "SystemExit" in run,
            "linux: VAD wav artifact verification must hash the fixture and fail")


def check(workflow):
    triggers = workflow.get("on", {})
    require(set(triggers) == {"push", "pull_request", "workflow_dispatch"}
            and triggers["push"].get("branches") == ["main", "dev"],
            "CI triggers must remain pull requests, main/dev pushes and manual dispatch")
    concurrency = workflow.get("concurrency", {})
    require(concurrency.get("group") == "ci-${{ github.ref }}", "CI must keep one concurrency group per ref")
    require(concurrency.get("cancel-in-progress") == PR_CANCEL, "only pull requests may cancel running CI")
    require(concurrency.get("queue") == "single", "CI must replace older pending runs in the single queue")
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
    check_linux_fixture(jobs["linux"])
    check_cargo_producers(jobs)


def self_test(workflow):
    def valid_workflow():
        check(workflow)

    def writer_save(document, job_id):
        return action_steps(document["jobs"][job_id], SAVE)[0]

    def add_cache_writer(document, job_id):
        save = deepcopy(writer_save(document, WINDOWS_WRITER_JOB))
        document["jobs"][job_id]["steps"].append(save)
        return save

    def pr_cache_write(document):
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = "success()"

    def ui_kit_cache_writer(document):
        add_cache_writer(document, "ui-kit")["if"] = "success()"

    def main_cancellation(document):
        document["concurrency"]["cancel-in-progress"] = "true"

    def main_queue_backlog(document):
        document["concurrency"]["queue"] = "${{ github.event_name == 'push' && 'max' || 'single' }}"

    def missing_restore_keys(document):
        del action_steps(document["jobs"]["linux"], RESTORE)[0]["with"]["restore-keys"]

    def broad_restore_key(document):
        action_steps(document["jobs"]["linux"], RESTORE)[0]["with"]["restore-keys"] = "v6-"

    def included_incremental_directory(document):
        settings = writer_save(document, WINDOWS_WRITER_JOB)["with"]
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

    def linux_writer_without_shard(document):
        writer_save(document, "linux")["if"] = SAVE_IF

    def linux_writer_wrong_shard(document):
        writer_save(document, "linux")["if"] = SAVE_IF + " && matrix.shard == 'dev-asr'"

    def windows_writer_without_shard(document):
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF

    def windows_writer_wrong_shard(document):
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF + " && matrix.shard == 'ui-asr'"

    def windows_writer_second_shard(document):
        first = writer_save_if(WINDOWS_WRITER_JOB)
        second = first.replace("library-asr", "ui-asr")
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = f"({first}) || ({second})"

    def second_windows_cache_writer(document):
        add_cache_writer(document, WINDOWS_WRITER_JOB)

    def linux_coverage_cache_writer(document):
        add_cache_writer(document, "linux-coverage")["with"]["key"] = "shared-linux-cache"

    def windows_coverage_cache_writer(document):
        add_cache_writer(document, "windows-coverage")["with"]["key"] = "shared-windows-cache"

    def windows_checks_cache_writer(document):
        add_cache_writer(document, "windows-checks")

    def writer_key_mismatch(document):
        job = document["jobs"][WINDOWS_WRITER_JOB]
        job["runs-on"] = "windows-2022"
        settings = action_steps(job, RESTORE)[0]["with"]
        settings["key"] = "-".join(key_dimensions("windows-2022"))
        settings["restore-keys"] = restore_key_prefix("windows-2022")

    def writer_toolchain_mismatch(document):
        rust = next(step for step in action_steps(document["jobs"][WINDOWS_WRITER_JOB], "dtolnay/rust-toolchain")
                    if step.get("id") == "rust")
        rust["with"]["toolchain"] = "stable-x86_64-pc-windows-msvc"

    def windows_save_before_tests(document):
        job = document["jobs"][WINDOWS_WRITER_JOB]
        steps = job["steps"]
        save = writer_save(document, WINDOWS_WRITER_JOB)
        steps.remove(save)
        steps.insert(steps.index(action_steps(job, RESTORE)[0]) + 1, save)

    def windows_metadata_warmup_missing(document):
        steps = document["jobs"][WINDOWS_WRITER_JOB]["steps"]
        steps[:] = [step for step in steps if run_commands(step) != METADATA_WARMUP_COMMANDS]

    def windows_metadata_warmup_wrong_condition(document):
        step = next(step for step in document["jobs"][WINDOWS_WRITER_JOB]["steps"]
                    if run_commands(step) == METADATA_WARMUP_COMMANDS)
        step["if"] = "success()"

    def writer_save_restore_keys(document):
        writer_save(document, WINDOWS_WRITER_JOB)["with"]["restore-keys"] = "v6-"

    valid_workflow()
    rejects(pr_cache_write, "save must require")
    rejects(ui_kit_cache_writer, "ui-kit must be restore-only")
    rejects(linux_writer_without_shard, "designated writer shard")
    rejects(linux_writer_wrong_shard, "designated writer shard")
    rejects(windows_writer_without_shard, "designated writer shard")
    rejects(windows_writer_wrong_shard, "designated writer shard")
    rejects(windows_writer_second_shard, "designated writer shard")
    rejects(second_windows_cache_writer, "expected one designated Cargo save")
    rejects(linux_coverage_cache_writer, "unexpected cache action")
    rejects(windows_coverage_cache_writer, "unexpected cache action")
    rejects(windows_checks_cache_writer, "windows-checks must be restore-only")
    rejects(writer_key_mismatch, "no compatible cache-writer producer")
    rejects(writer_toolchain_mismatch, "no compatible cache-writer producer")
    rejects(missing_restore_keys, "restore-keys must be exactly the compatibility prefix")
    rejects(broad_restore_key, "restore-keys must be exactly the compatibility prefix")
    rejects(included_incremental_directory, "exclude incremental directories")
    rejects(windows_save_before_tests, "final step after the test steps")
    rejects(windows_metadata_warmup_missing, "metadata warm-up")
    rejects(windows_metadata_warmup_wrong_condition, "metadata warm-up must use the writer cache condition")
    rejects(writer_save_restore_keys, "cache save must not use restore-keys")
    rejects(main_cancellation, "only pull requests")
    rejects(main_queue_backlog, "single queue")

    def fixture_pr_cache_write(document):
        action_steps(document["jobs"][FIXTURE_JOB], SAVE)[0]["if"] = "success()"

    def fixture_restore_key(document):
        action_steps(document["jobs"][FIXTURE_JOB], RESTORE)[0]["with"]["key"] = "vad-test-wav"

    def fixture_restore_keys_present(document):
        action_steps(document["jobs"][FIXTURE_JOB], RESTORE)[0]["with"]["restore-keys"] = "vad-wav-"

    def fixture_download_on_hit(document):
        fetch = next(step for step in document["jobs"][FIXTURE_JOB]["steps"]
                     if step.get("name") == FIXTURE_FETCH)
        fetch["if"] = "true"

    def swap_fixture_steps(document, first, second):
        steps = document["jobs"][FIXTURE_JOB]["steps"]
        first_index = steps.index(first)
        second_index = steps.index(second)
        steps[first_index], steps[second_index] = steps[second_index], steps[first_index]

    def fixture_verify_before_restore(document):
        job = document["jobs"][FIXTURE_JOB]
        verify = next(step for step in job["steps"] if step.get("name") == FIXTURE_VERIFY)
        swap_fixture_steps(document, verify, action_steps(job, RESTORE)[0])

    def fixture_fetch_before_restore(document):
        job = document["jobs"][FIXTURE_JOB]
        steps = job["steps"]
        fetch = next(step for step in steps if step.get("name") == FIXTURE_FETCH)
        restore = action_steps(job, RESTORE)[0]
        steps.remove(fetch)
        steps.insert(steps.index(restore), fetch)

    def fixture_save_before_verify(document):
        job = document["jobs"][FIXTURE_JOB]
        verify = next(step for step in job["steps"] if step.get("name") == FIXTURE_VERIFY)
        swap_fixture_steps(document, verify, action_steps(job, SAVE)[0])

    def fixture_publish_before_verify(document):
        job = document["jobs"][FIXTURE_JOB]
        steps = job["steps"]
        verify = next(step for step in steps if step.get("name") == FIXTURE_VERIFY)
        publish = next(step for step in steps if step.get("name") == FIXTURE_PUBLISH)
        steps.remove(publish)
        steps.insert(steps.index(verify), publish)

    def linux_verify_before_download(document):
        steps = document["jobs"]["linux"]["steps"]
        verify = next(step for step in steps if step.get("name") == SHARD_VERIFY)
        download = next(step for step in steps
                        if action(step) == DOWNLOAD and step.get("with", {}).get("name") == FIXTURE_ARTIFACT)
        verify_index = steps.index(verify)
        download_index = steps.index(download)
        steps[verify_index], steps[download_index] = steps[download_index], steps[verify_index]

    def linux_verify_removed(document):
        steps = document["jobs"]["linux"]["steps"]
        steps[:] = [step for step in steps if step.get("name") != SHARD_VERIFY]

    def fixture_verify_continue_on_error(document):
        step = next(step for step in document["jobs"][FIXTURE_JOB]["steps"]
                    if step.get("name") == FIXTURE_VERIFY)
        step["continue-on-error"] = True

    def fixture_fetch_continue_on_error(document):
        step = next(step for step in document["jobs"][FIXTURE_JOB]["steps"]
                    if step.get("name") == FIXTURE_FETCH)
        step["continue-on-error"] = True

    def linux_verify_continue_on_error(document):
        step = next(step for step in document["jobs"]["linux"]["steps"]
                    if step.get("name") == SHARD_VERIFY)
        step["continue-on-error"] = True

    rejects(fixture_pr_cache_write, "cache save must require")
    rejects(fixture_restore_key, "cache key must use the pinned wav hash")
    rejects(fixture_restore_keys_present, "cache lookup must stay within the exact pinned hash")
    rejects(fixture_download_on_hit, "must not run on a cache hit")
    rejects(fixture_verify_before_restore, "restore must run before cached wav verification")
    rejects(fixture_fetch_before_restore, "restore must run before wav fetch")
    rejects(fixture_save_before_verify, "verification must run before cache save")
    rejects(fixture_publish_before_verify, "verification must run before artifact publish")
    rejects(linux_verify_before_download, "must immediately follow download")
    rejects(linux_verify_removed, "expected VAD wav artifact verification")
    rejects(fixture_verify_continue_on_error, "cached wav verification must fail the job")
    rejects(fixture_fetch_continue_on_error, "wav fetch verification must fail the job")
    rejects(linux_verify_continue_on_error, "artifact verification must fail the job")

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
