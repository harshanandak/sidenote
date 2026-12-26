"""Check the cache and concurrency policy in the CI workflow."""

import argparse
from copy import deepcopy
from pathlib import Path
import re
import tomllib

import yaml


MAIN_PUSH = "github.event_name == 'push' && github.ref == 'refs/heads/main'"
PR_CANCEL = "${{ github.event_name == 'pull_request' }}"
SAVE_IF = f"success() && {MAIN_PUSH} && steps.cargo-cache.outputs.cache-hit != 'true'"
SAVE_KEY = "${{ steps.cargo-cache.outputs.cache-primary-key }}"
FIXTURE_JOB = "vad-wav"
FIXTURE_ID = "vad-wav-cache"
FIXTURE_SAVE_IF = f"success() && {MAIN_PUSH} && steps.vad-wav-cache.outputs.cache-hit != 'true'"
FIXTURE_SAVE_KEY = "${{ steps.vad-wav-cache.outputs.cache-primary-key }}"
FIXTURE_PATHS = [
    "target/l1-fixtures/test_silero_vad.${{ env.VAD_WAV_SHA256 }}.wav",
    "target/l1-fixtures/runtime.tar.bz2",
    "target/l1-fixtures/silero-vad-v6.2-F32.gguf",
]
FIXTURE_PINS = ("VAD_WAV_SHA256", "ORT_TARBALL_SHA256", "VAD_MODEL_SHA256")
FIXTURE_KEY = "linux-fixtures-" + "-".join("${{ env." + pin + " }}" for pin in FIXTURE_PINS)
FIXTURE_ARTIFACT = "linux-test-fixtures"
FIXTURE_FETCH = "Fetch and verify public test fixtures"
FIXTURE_VERIFY = "Verify public test fixtures"
FIXTURE_PUBLISH = "Publish public test fixtures"
SHARD_VERIFY = "Verify downloaded test fixtures"
SHARD_TESTS = "Run Linux shard tests"
RESTORE = "actions/cache/restore"
SAVE = "actions/cache/save"
UPLOAD = "actions/upload-artifact"
DOWNLOAD = "actions/download-artifact"
WRITER_SHARDS = {
    "linux": "matrix.shard == 'stable-asr'",
    "windows": "matrix.entry.name == 'library-asr'",
}
RESTORE_ONLY = set()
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
ASR_JOB = "windows-asr-msvc"
ASR_VULKAN_DIMENSION = "${{ env.VULKAN_SDK_VERSION }}"
ASR_HASH_FILES = ("${{ hashFiles('source/crates/sidenote-asr/Cargo.lock', "
                  "'source/crates/sidenote-asr/Cargo.toml', 'source/crates/sidenote-recorder/Cargo.toml', "
                  "'source/crates/sidenote-speakers/Cargo.toml', 'source/.cargo/config.toml') }}")
ASR_PATHS = [
    "~/.cargo/registry",
    "~/.cargo/git",
    "source/crates/sidenote-asr/target/${{ env.CARGO_BUILD_TARGET }}/release/*",
    "!source/crates/sidenote-asr/target/${{ env.CARGO_BUILD_TARGET }}/release/incremental",
    "source/crates/sidenote-asr/target/release/*",
    "!source/crates/sidenote-asr/target/release/incremental",
]
ASR_BUILD = "Build sidenote-asr for MSVC"
ASR_DUMPBIN = "Check sidenote-asr.exe needs no Visual C++ Redistributable or static Vulkan loader"
ROOT_HASH_FILES = "${{ hashFiles('Cargo.lock', '**/Cargo.toml', '.cargo/config.toml') }}"
METADATA_WARMUP_COMMANDS = [
    "cargo check --workspace --locked --tests --features dev",
    "cargo clippy --workspace --locked --all-targets --features asr-runtime -- -D warnings",
    "cargo clippy --workspace --locked --all-targets --features dev,asr-runtime -- -D warnings",
]
TOOLCHAIN_FILES = [
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
    ".github/workflows/render.yml",
    "CONTRIBUTING.md",
    "README.md",
    "build.ps1",
    "docs/linux-desktop.md",
    "docs/linux-server.md",
    "src/ui/kit/gallery/README.md",
    "tests/linux_package.py",
    "tools/check.py",
    "tools/linux_test_env.sh",
    "tools/local-build-tests.ps1",
    "tools/pack_linux.py",
    "tools/pack_release.ps1",
    "tools/perf/README.md",
    "tools/release_ci.ps1",
    "tools/release_gate.ps1",
    "tools/release_pack.ps1",
    "tools/release_update_proof.ps1",
    "tools/workflows/pr-preflight.mjs",
    "tools/workflows/rust-check.mjs",
]
TOOLCHAIN_NAME = re.compile(
    r"""(?:RUSTUP_TOOLCHAIN[ \t]*[:=]|\btoolchain:|--toolchain[ ]|toolchain[ ]install[ ]|toolchains/"""
    r"""|cargo[ ]\+|\.ps1[ ]\+|'\+(?=\S+-x86_64)|`(?=[\w.]+-x86_64)|'\^(?=\S+-x86_64))[ \t]*["']?([\w.\\]+)""")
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


def key_dimensions(runner_label, extra_dimensions=(), hash_files=ROOT_HASH_FILES):
    return [
        "${{ env.CARGO_CACHE_SCHEMA }}",
        "${{ runner.os }}",
        "${{ runner.arch }}",
        runner_label,
        "${{ env.CARGO_BUILD_TARGET }}",
        "${{ steps.rust.outputs.cachekey }}",
        *extra_dimensions,
        hash_files,
    ]


def restore_key_prefix(runner_label, extra_dimensions=(), hash_files=ROOT_HASH_FILES):
    return "-".join(key_dimensions(runner_label, extra_dimensions, hash_files)[:-1]) + "-"


def writer_save_if(job_id):
    return SAVE_IF + f" && {WRITER_SHARDS[job_id]}"


def run_commands(step):
    return [line.strip() for line in step.get("run", "").splitlines() if line.strip()]


def check_split_cargo_cache(job_id, job, *, paths, key, restore_prefix, save_if, expect_save,
                            save_count_message, save_if_message):
    steps = job.get("steps", [])
    restores = action_steps(job, RESTORE)
    saves = action_steps(job, SAVE)
    require(len(restores) == 1, f"{job_id}: expected one Cargo restore")
    if expect_save:
        require(len(saves) == 1, save_count_message)
    else:
        require(not saves, save_count_message)
    restore = restores[0]
    require(restore.get("id") == "cargo-cache", f"{job_id}: unexpected Cargo restore ID")
    for save in saves:
        require(steps.index(restore) < steps.index(save),
                f"{job_id}: restore must run before save")
        require(expression(save.get("if", "")) == save_if, save_if_message)
        require(save.get("with", {}).get("key") == SAVE_KEY, f"{job_id}: save must use the primary restore key")
        require(steps.index(save) == len(steps) - 1,
                f"{job_id}: cache save must be the final step after the test steps")
        prune = steps[-2]
        python = "python3" if job_id == "linux" else "python"
        require(prune.get("run") == f"{python} -I tools/ci_prune_cargo.py"
                and expression(prune.get("if", "")) == save_if,
                f"{job_id}: prune immediately before save under the same writer condition")
        require_fatal(prune, f"{job_id}: pruning failures must block the save")
    restore_settings = restore.get("with", {})
    require(restore_settings.get("key") == key,
            f"{job_id}: cache key must include schema, runner, target, toolchain, manifests and config")
    require(restore_settings.get("restore-keys") == restore_prefix,
            f"{job_id}: restore-keys must be exactly the compatibility prefix")
    require(job.get("env", {}).get("CARGO_BUILD_TARGET"), f"{job_id}: build target must be set")
    require("CARGO_CACHE_SCHEMA" not in job.get("env", {}), f"{job_id}: cache schema must come from the workflow")
    rust = [step for step in action_steps(job, "dtolnay/rust-toolchain") if step.get("id") == "rust"]
    require(len(rust) == 1 and steps.index(rust[0]) < steps.index(restore),
            f"{job_id}: restore must use the installed Rust toolchain's cache key")

    for step in restores + saves:
        settings = step.get("with", {})
        require(settings.get("path", "").splitlines() == paths, f"{job_id}: cache paths must exclude incremental directories")
        require(settings.get("enableCrossOsArchive", "false") == "false",
                f"{job_id}: cache lookup must stay within the compatibility key and platform")
        require(not {"CARGO_CACHE_SCHEMA", "CARGO_BUILD_TARGET"}.intersection(step.get("env", {})),
                f"{job_id}: cache steps must inherit the schema and build target")
    for save in saves:
        require("restore-keys" not in save.get("with", {}),
                f"{job_id}: cache save must not use restore-keys")


def check_cargo_job(job_id, job):
    writer = job_id in WRITER_SHARDS
    expected_save_if = writer_save_if(job_id) if writer else ""
    check_split_cargo_cache(
        job_id, job,
        paths=PATHS,
        key="-".join(key_dimensions(job["runs-on"])),
        restore_prefix=restore_key_prefix(job["runs-on"]),
        save_if=expected_save_if,
        expect_save=writer,
        save_count_message=(f"{job_id}: expected one designated Cargo save" if writer
                            else f"{job_id} must be restore-only"),
        save_if_message=(f"{job_id}: cache save must require a successful main push, "
                         "a miss and the designated writer shard"),
    )
    if job_id == WINDOWS_WRITER_JOB:
        steps = job.get("steps", [])
        saves = action_steps(job, SAVE)
        warmups = [step for step in steps if run_commands(step) == METADATA_WARMUP_COMMANDS]
        require(len(warmups) == 1, f"{job_id}: expected one Cargo check metadata warm-up step")
        warmup = warmups[0]
        require(expression(warmup.get("if", "")) == expected_save_if,
                f"{job_id}: metadata warm-up must use the writer cache condition")
        require(steps.index(warmup) < steps.index(saves[0]),
                f"{job_id}: cache save must run after the metadata warm-up step")


def asr_key_dimensions(runner_label):
    return key_dimensions(runner_label, [ASR_VULKAN_DIMENSION], ASR_HASH_FILES)


def asr_restore_key_prefix(runner_label):
    return restore_key_prefix(runner_label, [ASR_VULKAN_DIMENSION], ASR_HASH_FILES)


def check_asr_job(job):
    check_split_cargo_cache(
        ASR_JOB, job,
        paths=ASR_PATHS,
        key="-".join(asr_key_dimensions(job["runs-on"])),
        restore_prefix=asr_restore_key_prefix(job["runs-on"]),
        save_if=SAVE_IF,
        expect_save=True,
        save_count_message=f"{ASR_JOB}: expected one Cargo save",
        save_if_message=f"{ASR_JOB}: cache save must require a successful main push and a miss",
    )
    env = job.get("env", {})
    require(env.get("VULKAN_SDK_VERSION"),
            f"{ASR_JOB}: Vulkan SDK version must be pinned once in the job environment")
    installs = action_steps(job, "humbletim/install-vulkan-sdk")
    require(len(installs) == 1, f"{ASR_JOB}: expected one Vulkan SDK install")
    require(installs[0].get("with", {}).get("version") == "${{ env.VULKAN_SDK_VERSION }}",
            f"{ASR_JOB}: Vulkan SDK install must use the job environment version")

    steps = job.get("steps", [])
    restore = action_steps(job, RESTORE)[0]
    save = action_steps(job, SAVE)[0]
    builds = [step for step in steps if step.get("name") == ASR_BUILD]
    dumpbins = [step for step in steps if step.get("name") == ASR_DUMPBIN]
    require(len(builds) == 1 and len(dumpbins) == 1,
            f"{ASR_JOB}: expected one MSVC build and one dumpbin check")
    require(steps.index(restore) < steps.index(builds[0]),
            f"{ASR_JOB}: cache restore must run before the MSVC build")
    require(steps.index(builds[0]) < steps.index(dumpbins[0]) < steps.index(save),
            f"{ASR_JOB}: cache save must run after the dumpbin check")


def check_asr_selection(jobs):
    outputs = jobs["changes"].get("outputs", {})
    require(outputs.get("asr") == "${{ steps.paths.outputs.asr }}",
            "changes: asr output must come from the path classifier")
    require(expression(jobs[ASR_JOB].get("if", "")) == "needs.changes.outputs.asr == 'true'",
            f"{ASR_JOB}: job selection must use the asr output")
    verify = [step for step in jobs["gate"].get("steps", []) if step.get("name") == "Verify required job results"]
    require(len(verify) == 1, "gate: expected one required-job verification step")
    expected = "${{ needs.windows-asr-msvc.result }}/${{ needs.changes.outputs.asr }}"
    require(verify[0].get("env", {}).get("WINDOWS_ASR_MSVC") == expected,
            "gate: WINDOWS_ASR_MSVC must use the asr output")


def rust_channel():
    return tomllib.loads(Path("rust-toolchain.toml").read_text(encoding="utf-8"))["toolchain"]["channel"]


def check_toolchain_names(path, text):
    version = rust_channel().partition("-")[0]
    require(re.fullmatch(r"\d+\.\d+\.\d+", version), "rust-toolchain.toml must name an exact Rust version")
    names = [name.replace("\\", "") for name in TOOLCHAIN_NAME.findall(text)]
    require(names, f"{path}: expected a Rust toolchain name")
    for name in names:
        require(name == version, f"{path}: Rust toolchain {name} differs from {version} in rust-toolchain.toml")


def check_toolchain_files():
    for path in TOOLCHAIN_FILES:
        check_toolchain_names(path, Path(path).read_text(encoding="utf-8"))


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
    windows = jobs[WINDOWS_WRITER_JOB]
    require(windows.get("runs-on") == "windows-latest"
            and cargo_signature(windows) == ("x86_64-pc-windows-gnu", rust_channel(), "x86_64-pc-windows-gnu"),
            f"{WINDOWS_WRITER_JOB}: cache key has no compatible cache-writer producer")
    for job_id in sorted(CARGO_JOBS):
        job = jobs[job_id]
        key = action_steps(job, RESTORE)[0].get("with", {}).get("key")
        compatible = [producer for producer in producers.get(key, [])
                      if cargo_signature(jobs[producer]) == cargo_signature(job)]
        require(compatible, f"{job_id}: cache key has no compatible cache-writer producer")


def require_pinned_hashes(step, job_id):
    run = step.get("run", "")
    require(all(pin in run for pin in FIXTURE_PINS) and "hashlib.sha256" in run and "SystemExit" in run,
            f"{job_id}: {step['name']} must hash every pinned fixture and fail")
    require_fatal(step, f"{job_id}: {step['name']} must fail the job")


def check_fixture_job(job):
    steps = job.get("steps", [])
    restores = action_steps(job, RESTORE)
    saves = action_steps(job, SAVE)
    require(len(restores) == 1, f"{FIXTURE_JOB}: expected one fixture cache restore")
    require(len(saves) == 1, f"{FIXTURE_JOB}: expected one fixture cache save")
    restore = restores[0]
    save = saves[0]
    require(restore.get("id") == FIXTURE_ID, f"{FIXTURE_JOB}: unexpected fixture cache restore ID")
    require(restore.get("with", {}).get("key") == FIXTURE_KEY,
            f"{FIXTURE_JOB}: cache key must use every pinned fixture hash")
    require(expression(save.get("if", "")) == FIXTURE_SAVE_IF,
            f"{FIXTURE_JOB}: cache save must require a successful main push and a miss")
    require(save.get("with", {}).get("key") == FIXTURE_SAVE_KEY,
            f"{FIXTURE_JOB}: cache save must use the primary restore key")
    for step in restores + saves:
        settings = step.get("with", {})
        require(settings.get("path", "").splitlines() == FIXTURE_PATHS,
                f"{FIXTURE_JOB}: cache paths must be the pinned fixtures")
        require("restore-keys" not in settings and settings.get("enableCrossOsArchive", "false") == "false",
                f"{FIXTURE_JOB}: cache lookup must stay within the exact pinned hashes")

    fetch = [step for step in steps if step.get("name") == FIXTURE_FETCH]
    verify = [step for step in steps if step.get("name") == FIXTURE_VERIFY]
    publish = [step for step in steps if step.get("name") == FIXTURE_PUBLISH]
    require(len(fetch) == 1 and len(verify) == 1, f"{FIXTURE_JOB}: expected fixture fetch and verify steps")
    require(len(publish) == 1 and action(publish[0]) == UPLOAD,
            f"{FIXTURE_JOB}: expected one fixture artifact publish step")
    settings = publish[0].get("with", {})
    require(settings.get("name") == FIXTURE_ARTIFACT and settings.get("path", "").splitlines() == FIXTURE_PATHS,
            f"{FIXTURE_JOB}: artifact publish must use the pinned fixtures")
    require(expression(fetch[0].get("if", "")) == f"steps.{FIXTURE_ID}.outputs.cache-hit != 'true'",
            f"{FIXTURE_JOB}: fixture download must not run on a cache hit")
    require(not verify[0].get("if"), f"{FIXTURE_JOB}: fixture verification must be unconditional")
    require_pinned_hashes(fetch[0], FIXTURE_JOB)
    require_pinned_hashes(verify[0], FIXTURE_JOB)
    require(steps.index(restore) < steps.index(fetch[0]) < steps.index(verify[0]),
            f"{FIXTURE_JOB}: fixtures must be restored, fetched, then verified")
    require(steps.index(verify[0]) < min(steps.index(save), steps.index(publish[0])),
            f"{FIXTURE_JOB}: verification must run before cache save and artifact publish")


def check_linux_fixture(job):
    steps = job.get("steps", [])
    downloads = [step for step in steps
                 if action(step) == DOWNLOAD and step.get("with", {}).get("name") == FIXTURE_ARTIFACT]
    verify = [step for step in steps if step.get("name") == SHARD_VERIFY]
    tests = [step for step in steps if step.get("name") == SHARD_TESTS]
    require(len(downloads) == 1, "linux: expected one fixture artifact download")
    require(len(verify) == 1, "linux: expected fixture artifact verification")
    require(len(tests) == 1, "linux: expected one shard test step")
    require(steps.index(verify[0]) == steps.index(downloads[0]) + 1,
            "linux: fixture artifact verification must immediately follow download")
    require(steps.index(verify[0]) < steps.index(tests[0]),
            "linux: fixture artifact verification must run before the tests")
    require(not verify[0].get("if"), "linux: fixture artifact verification must be unconditional")
    require_pinned_hashes(verify[0], "linux")
    require(job.get("env", {}).get("SIDENOTE_TEST_FIXTURES_OFFLINE") == "1",
            "linux: tests must not download fixtures")


def check(workflow):
    triggers = workflow.get("on", {})
    require(set(triggers) == {"push", "pull_request", "merge_group", "workflow_dispatch"}
            and triggers["push"].get("branches") == ["main", "dev"],
            "CI triggers must be pull requests, merge groups, main/dev pushes and manual dispatch")
    concurrency = workflow.get("concurrency", {})
    require(concurrency.get("group") == "ci-${{ github.ref }}", "CI must keep one concurrency group per ref")
    require(concurrency.get("cancel-in-progress") == PR_CANCEL, "only pull requests may cancel running CI")
    require(concurrency.get("queue") == "single", "CI must replace older pending runs in the single queue")
    require(re.fullmatch(r"v[1-9][0-9]*", workflow.get("env", {}).get("CARGO_CACHE_SCHEMA", "")),
            "CI must define a versioned Cargo cache schema")

    jobs = workflow["jobs"]
    require(CARGO_JOBS <= jobs.keys(), "expected all Cargo cache jobs")
    require(ASR_JOB in jobs, "expected the MSVC ASR cache job")
    for job_id, job in jobs.items():
        for step in job.get("steps", []):
            name = action(step)
            settings = step.get("with", {})
            if name in SETUP_CACHE_INPUTS:
                key, expected = SETUP_CACHE_INPUTS[name]
                require(settings.get(key) == expected, f"{job_id}: {name} caching must be main-push-only")
            if name == "actions/cache" or name.startswith("actions/cache/"):
                require(job_id in CARGO_JOBS | {FIXTURE_JOB, ASR_JOB} and name in {RESTORE, SAVE},
                        f"{job_id}: unexpected cache action {name}; combined restore/save can write on PRs")
        if job_id in CARGO_JOBS:
            check_cargo_job(job_id, job)
    check_asr_job(jobs[ASR_JOB])
    check_asr_selection(jobs)
    require(FIXTURE_JOB in jobs, "expected the Linux fixture job")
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
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF + " && matrix.entry.name == 'ui-kit'"

    def checks_cache_writer(document):
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF + " && matrix.entry.name == 'checks'"

    def integration_cache_writer(document):
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF + " && matrix.entry.name == 'integration'"

    def combined_entry_cache_writer(document):
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF + " && contains(matrix.entry.parts, 'library-asr')"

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
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = SAVE_IF + " && matrix.entry.name == 'ui-asr'"

    def windows_writer_second_shard(document):
        first = writer_save_if(WINDOWS_WRITER_JOB)
        second = first.replace("library-asr", "ui-asr")
        writer_save(document, WINDOWS_WRITER_JOB)["if"] = f"({first}) || ({second})"

    def second_windows_cache_writer(document):
        add_cache_writer(document, WINDOWS_WRITER_JOB)

    def gate_cache_writer(document):
        add_cache_writer(document, "gate")["with"]["key"] = "shared-gate-cache"

    def writer_key_mismatch(document):
        job = document["jobs"][WINDOWS_WRITER_JOB]
        job["runs-on"] = "windows-2022"
        settings = action_steps(job, RESTORE)[0]["with"]
        settings["key"] = "-".join(key_dimensions("windows-2022"))
        settings["restore-keys"] = restore_key_prefix("windows-2022")

    def writer_toolchain_mismatch(document):
        rust = next(step for step in action_steps(document["jobs"][WINDOWS_WRITER_JOB], "dtolnay/rust-toolchain")
                    if step.get("id") == "rust")
        rust["with"]["toolchain"] = rust_channel().replace("-gnu", "-msvc")

    def windows_save_before_tests(document):
        job = document["jobs"][WINDOWS_WRITER_JOB]
        steps = job["steps"]
        save = writer_save(document, WINDOWS_WRITER_JOB)
        steps.remove(save)
        steps.insert(steps.index(action_steps(job, RESTORE)[0]) + 1, save)

    def optional_prune(document):
        document["jobs"][WINDOWS_WRITER_JOB]["steps"][-2]["continue-on-error"] = True

    def windows_metadata_warmup_missing(document):
        steps = document["jobs"][WINDOWS_WRITER_JOB]["steps"]
        steps[:] = [step for step in steps if run_commands(step) != METADATA_WARMUP_COMMANDS]

    def windows_metadata_warmup_wrong_condition(document):
        step = next(step for step in document["jobs"][WINDOWS_WRITER_JOB]["steps"]
                    if run_commands(step) == METADATA_WARMUP_COMMANDS)
        step["if"] = "success()"

    def writer_save_restore_keys(document):
        writer_save(document, WINDOWS_WRITER_JOB)["with"]["restore-keys"] = "v6-"

    def asr_pr_cache_write(document):
        writer_save(document, ASR_JOB)["if"] = "success()"

    def asr_vulkan_missing(document):
        settings = action_steps(document["jobs"][ASR_JOB], RESTORE)[0]["with"]
        settings["key"] = settings["key"].replace(f"-{ASR_VULKAN_DIMENSION}-", "-")

    def gate_asr_uses_windows(document):
        env = next(step for step in document["jobs"]["gate"]["steps"]
                   if step.get("name") == "Verify required job results")["env"]
        env["WINDOWS_ASR_MSVC"] = env["WINDOWS_ASR_MSVC"].replace("outputs.asr", "outputs.windows")

    def missing_merge_group(document):
        del document["on"]["merge_group"]

    def extra_trigger(document):
        document["on"]["pull_request_target"] = {}

    valid_workflow()
    rejects(missing_merge_group, "CI triggers must be")
    rejects(extra_trigger, "CI triggers must be")
    rejects(pr_cache_write, "save must require")
    rejects(ui_kit_cache_writer, "designated writer shard")
    rejects(checks_cache_writer, "designated writer shard")
    rejects(integration_cache_writer, "designated writer shard")
    rejects(combined_entry_cache_writer, "designated writer shard")
    rejects(linux_writer_without_shard, "designated writer shard")
    rejects(linux_writer_wrong_shard, "designated writer shard")
    rejects(windows_writer_without_shard, "designated writer shard")
    rejects(windows_writer_wrong_shard, "designated writer shard")
    rejects(windows_writer_second_shard, "designated writer shard")
    rejects(second_windows_cache_writer, "expected one designated Cargo save")
    rejects(gate_cache_writer, "unexpected cache action")
    rejects(writer_key_mismatch, "no compatible cache-writer producer")
    rejects(writer_toolchain_mismatch, "no compatible cache-writer producer")
    rejects(missing_restore_keys, "restore-keys must be exactly the compatibility prefix")
    rejects(broad_restore_key, "restore-keys must be exactly the compatibility prefix")
    rejects(included_incremental_directory, "exclude incremental directories")
    rejects(optional_prune, "pruning failures must block the save")
    rejects(windows_save_before_tests, "final step after the test steps")
    rejects(windows_metadata_warmup_missing, "metadata warm-up")
    rejects(windows_metadata_warmup_wrong_condition, "metadata warm-up must use the writer cache condition")
    rejects(writer_save_restore_keys, "cache save must not use restore-keys")
    rejects(asr_pr_cache_write, "cache save must require")
    rejects(asr_vulkan_missing, "cache key must include")
    rejects(gate_asr_uses_windows, "WINDOWS_ASR_MSVC")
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

    def move_fixture_step(document, name, before):
        steps = document["jobs"][FIXTURE_JOB]["steps"]
        step = next(step for step in steps if step.get("name") == name)
        steps.remove(step)
        steps.insert(next(index for index, other in enumerate(steps) if before(other)), step)

    def fixture_verify_before_fetch(document):
        move_fixture_step(document, FIXTURE_VERIFY, lambda step: step.get("name") == FIXTURE_FETCH)

    def fixture_fetch_before_restore(document):
        move_fixture_step(document, FIXTURE_FETCH, lambda step: action(step) == RESTORE)

    def fixture_save_before_verify(document):
        name = action_steps(document["jobs"][FIXTURE_JOB], SAVE)[0]["name"]
        move_fixture_step(document, name, lambda step: step.get("name") == FIXTURE_VERIFY)

    def fixture_publish_before_verify(document):
        move_fixture_step(document, FIXTURE_PUBLISH, lambda step: step.get("name") == FIXTURE_VERIFY)

    def fixture_verify_conditional(document):
        step = next(step for step in document["jobs"][FIXTURE_JOB]["steps"]
                    if step.get("name") == FIXTURE_VERIFY)
        step["if"] = "false"

    def linux_tests_online(document):
        del document["jobs"]["linux"]["env"]["SIDENOTE_TEST_FIXTURES_OFFLINE"]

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
    rejects(fixture_restore_key, "cache key must use every pinned fixture hash")
    rejects(fixture_restore_keys_present, "cache lookup must stay within the exact pinned hashes")
    rejects(fixture_download_on_hit, "must not run on a cache hit")
    rejects(fixture_verify_before_fetch, "restored, fetched, then verified")
    rejects(fixture_fetch_before_restore, "restored, fetched, then verified")
    rejects(fixture_save_before_verify, "before cache save and artifact publish")
    rejects(fixture_publish_before_verify, "before cache save and artifact publish")
    rejects(fixture_verify_conditional, "verification must be unconditional")
    rejects(linux_verify_before_download, "must immediately follow download")
    rejects(linux_verify_removed, "expected fixture artifact verification")
    rejects(linux_tests_online, "must not download fixtures")
    rejects(fixture_verify_continue_on_error, f"{FIXTURE_VERIFY} must fail the job")
    rejects(fixture_fetch_continue_on_error, f"{FIXTURE_FETCH} must fail the job")
    rejects(linux_verify_continue_on_error, f"{SHARD_VERIFY} must fail the job")

    for job_id, name in ((FIXTURE_JOB, FIXTURE_FETCH), (FIXTURE_JOB, FIXTURE_VERIFY), ("linux", SHARD_VERIFY)):
        for pin in FIXTURE_PINS:
            def unpinned_fixture(document):
                step = next(step for step in document["jobs"][job_id]["steps"] if step.get("name") == name)
                step["run"] = step["run"].replace(pin, "UNPINNED")

            rejects(unpinned_fixture, "must hash every pinned fixture and fail")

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

    for path in TOOLCHAIN_FILES:
        text = Path(path).read_text(encoding="utf-8")
        for match in TOOLCHAIN_NAME.finditer(text):
            for other in ("stable", "1.0.0"):
                try:
                    check_toolchain_names(path, text[:match.start(1)] + other + text[match.end(1):])
                except ValueError as error:
                    require(f"toolchain {other} differs from" in str(error), f"{path}: unexpected error: {error}")
                else:
                    raise ValueError(f"{path}: contract accepted Rust toolchain {other}")
    print("CI cache contract fixtures passed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workflow", nargs="?", type=Path, default=Path(".github/workflows/ci.yml"))
    parser.add_argument("--self-test", action="store_true")
    args = parser.parse_args()
    try:
        workflow = yaml.load(args.workflow.read_text(encoding="utf-8"), Loader=WorkflowLoader)
        check_toolchain_files()
        if args.self_test:
            self_test(workflow)
        else:
            check(workflow)
    except (OSError, ValueError, yaml.YAMLError) as error:
        parser.exit(1, f"CI cache contract: {error}\n")
    print("CI cache contract passed")


if __name__ == "__main__":
    main()
