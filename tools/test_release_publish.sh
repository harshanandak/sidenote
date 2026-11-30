#!/usr/bin/env bash
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/assets"
touch "$tmp/assets"/{sidenote-0.1.1-dev.2.main.135-latest-full.nupkg,sidenote-latest-Setup.exe,releases.latest.json}
(cd "$tmp/assets" && sha256sum -- * > SHA256SUMS)
export RUNNER_TEMP="$tmp" ASSET_DIR="$tmp/assets" DRY_RUN=1
export RELEASE_TAG=v0.1.1-dev.2.main.135 RELEASE_SHA=0123456789abcdef0123456789abcdef01234567
export GITHUB_EVENT_NAME=workflow_run GITHUB_REPOSITORY=fixture/sidenote

respond() {
    if [[ $1 == error ]]; then
        echo 'Simulated GitHub API error' >&2
        return 1
    fi
    printf '%s\n' "$1"
}

asset_inventory() {
    local asset digest
    for asset; do
        digest=$(sha256sum -- "$asset") || return 1
        if [[ $RELEASE_STATE == bad-digest && $asset == *.nupkg ]]; then
            digest=$(printf '%064d' 0)
        fi
        jq -cn --arg name "${asset##*/}" --arg digest "sha256:${digest%% *}" '{name: $name, digest: $digest}' || return 1
    done | jq -s '{assets: .}'
}

after_write() {
    if [[ ${DEATH_AT:-} == "$1" ]]; then kill -KILL "$$"; fi
}

mock_upload() {
    local asset name boundary replace=${*: -1}
    while [[ $1 != --repo ]]; do
        asset=$1
        name=${asset##*/}
        boundary=
        if [[ $asset == */previous/* ]]; then boundary=restore-; fi
        printf 'upload %s\n' "$name" >> "$WRITE_LOG"
        if [[ $name == "${FAIL_UPLOAD_NAME:-}" || ( $boundary == restore- && $name == "${FAIL_RESTORE_NAME:-}" ) ]]; then
            echo "Simulated failed upload of $name" >&2
            return 1
        fi
        if [[ -e $REMOTE_ASSETS/$name ]]; then
            [[ $replace == --clobber ]] || return 1
            rm -- "$REMOTE_ASSETS/$name" || return 1
            after_write "${boundary}clobber:$name"
            if [[ $name == releases.latest.json && ${FAIL_FEED_UPLOAD:-0} == 1 ]]; then
                echo 'Simulated failed feed upload after deletion' >&2
                return 1
            fi
            if [[ $name == SHA256SUMS && ${FAIL_CHECKSUM_UPLOAD:-0} == 1 ]]; then
                echo 'Simulated failed checksum upload after deletion' >&2
                return 1
            fi
        fi
        cp -- "$asset" "$REMOTE_ASSETS/" || return 1
        after_write "${boundary}upload:$name"
        shift
    done
}

curl() {
    [[ $1 == --disable && -z $GH_TOKEN$GITHUB_TOKEN$GH_ENTERPRISE_TOKEN$GITHUB_ENTERPRISE_TOKEN &&
        $* != *Authorization:* ]] || return 1
    local url=${*: -1} name title="Sidenote latest $RELEASE_TAG" target=$RELEASE_SHA
    name=${url##*/}
    local notes="$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" fault=
    if [[ -n ${REMOTE_STATE:-} ]]; then
        title=$(<"$REMOTE_STATE/title")
        target=$(<"$REMOTE_STATE/tag-sha")
        notes="$REMOTE_STATE/notes"
    fi
    if [[ $target == "$RELEASE_SHA" ]]; then fault=${READBACK_FAULT:-}; fi
    case $url in
        https://api.github.com/repos/fixture/sidenote/releases/tags/latest-main)
            if [[ $fault == title ]]; then title=wrong; fi
            if [[ $fault == notes ]]; then notes=/dev/null; fi
            jq -cn --arg title "$title" --rawfile notes "$notes" \
                '{id:1,name:$title,body:$notes,tag_name:"latest-main",draft:false,prerelease:true}' ;;
        https://api.github.com/repos/fixture/sidenote/git/ref/tags/latest-main)
            if [[ $fault == tag ]]; then target=abcdef0123456789abcdef0123456789abcdef01; fi
            if [[ ${ANNOTATED_REF:-0} == 1 ]]; then
                echo '{"object":{"sha":"1111111111111111111111111111111111111111","type":"tag"}}'
                return
            fi
            jq -cn --arg sha "$target" '{object:{sha:$sha,type:"commit"}}' ;;
        https://api.github.com/repos/fixture/sidenote/git/tags/1111111111111111111111111111111111111111)
            jq -cn --arg sha "$target" '{object:{sha:$sha,type:"commit"}}' ;;
        https://github.com/fixture/sidenote/releases/download/latest-main/*)
            if [[ $fault == download && $name == sidenote-latest-Setup.exe ]]; then return 1; fi
            if [[ $fault == stale && $name == releases.latest.json ]]; then cat "$STALE_FEED"; return; fi
            cat -- "$REMOTE_ASSETS/$name" || return 1
            if [[ $fault == "$name" ]]; then printf 'mutation\n'; fi ;;
        *) echo 'Unexpected public Latest read.' >&2; return 1 ;;
    esac
}

gh() {
    case "$1 $2" in
        "api repos/fixture/sidenote/compare/$RELEASE_SHA...heads/main?per_page=1") respond "$MAIN_STATUS" ;;
        'api repos/fixture/sidenote/git/matching-refs/tags/latest-main')
            case $TAG_RESPONSE in
                exact) echo '[{"ref":"refs/tags/latest-main"}]' ;;
                prefix) echo '[{"ref":"refs/tags/latest-main-old"}]' ;;
                absent) echo '[]' ;;
                *) respond "$TAG_RESPONSE" ;;
            esac
            ;;
        "api repos/fixture/sidenote/compare/tags/latest-main...$RELEASE_SHA?per_page=1")
            if [[ -n ${REMOTE_STATE:-} && $(<"$REMOTE_STATE/tag-sha") == "$RELEASE_SHA" ]]; then
                echo identical
            else
                respond "$LATEST_STATUS"
            fi
            ;;
        'release download')
            if [[ -n ${REMOTE_ASSETS:-} ]]; then cat "$REMOTE_ASSETS/releases.latest.json"; return; fi
            local version=$PUBLISHED_VERSION
            case $PUBLISHED_VERSION in
                error) respond error; return ;;
                malformed) echo '{"Assets":[]}'; return ;;
                multiple) version=0.1.1-dev.2.main.122 ;;
            esac
            printf '{"Assets":[{"Type":"Full","PackageId":"sidenote","Version":"%s","FileName":"sidenote-%s-latest-full.nupkg"}]}\n' \
                "$version" "$version"
            if [[ $PUBLISHED_VERSION == multiple ]]; then echo '{}'; fi
            ;;
        'release view')
            if [[ $RELEASE_STATE == missing ]]; then
                echo 'release not found' >&2
                return 1
            fi
            case "$*" in
                *'--json isDraft,name'*)
                    if [[ -n ${REMOTE_STATE:-} ]]; then
                        printf 'false %s\n' "$(<"$REMOTE_STATE/title")"
                    else
                        case $RELEASE_STATE in
                            draft|bad-digest) echo "true Sidenote latest $RELEASE_TAG" ;;
                            complete) echo "false Sidenote latest $RELEASE_TAG" ;;
                            *) echo 'false Sidenote latest v0.1.1-dev.2.main.136' ;;
                        esac
                    fi
                    ;;
                *'--json isPrerelease,body'*)
                    if [[ -n ${REMOTE_STATE:-} ]]; then
                        cat "$REMOTE_STATE/notes"
                    else
                        cat "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md"
                    fi
                    ;;
                *'--json assets'*)
                    if [[ -n ${REMOTE_ASSETS:-} ]]; then
                        asset_inventory "$REMOTE_ASSETS"/*
                    else
                        case $RELEASE_STATE in
                            draft|complete|incomplete|bad-digest) asset_inventory "$ASSET_DIR"/* ;;
                            exists) asset_inventory "$ASSET_DIR/releases.latest.json" ;;
                            inventory-error) respond error ;;
                            inventory-empty) echo '{"assets":[]}' ;;
                            inventory-no-full)
                                jq -cn --arg digest "sha256:$(printf '%064d' 0)" \
                                    '{assets: [
                                        {name: "sidenote-0.1.1-dev.2.main.0135-latest-full.nupkg", digest: $digest},
                                        {name: "sidenote-0.1.1-dev.2.main.135-latest-delta.nupkg", digest: $digest}
                                    ]}'
                                ;;
                            inventory-malformed) echo '{"assets":[{}]}' ;;
                            inventory-no-response) : ;;
                            inventory-duplicate) asset_inventory "$ASSET_DIR/releases.latest.json" "$ASSET_DIR/releases.latest.json" ;;
                        esac
                    fi
                    ;;
                *) echo "Unexpected release lookup: $*" >&2; return 1 ;;
            esac
            ;;
        'release upload') [[ -n ${REMOTE_ASSETS:-} ]] && mock_upload "${@:4}" ;;
        'release delete-asset')
            [[ -n ${REMOTE_ASSETS:-} && $# == 7 && $3 == latest-main &&
                $5 == --repo && $6 == "$GITHUB_REPOSITORY" && $7 == --yes && -f $REMOTE_ASSETS/$4 ]] || return 1
            printf 'delete-asset %s\n' "$4" >> "$WRITE_LOG"
            if [[ ${FAIL_ASSET_DELETE:-0} == 1 ]]; then
                echo 'Simulated failed asset deletion' >&2
                return 1
            fi
            rm -- "$REMOTE_ASSETS/$4" && after_write "delete:$4"
            ;;
        'api -X')
            [[ -n ${REMOTE_ASSETS:-} ]] || return 1
            cmp -s -- <(printf '%s\0' "$@") <(printf '%s\0' api -X PATCH \
                "repos/$GITHUB_REPOSITORY/git/refs/tags/latest-main" -f "sha=$RELEASE_SHA" -F force=true --silent) || {
                printf 'Unexpected Latest tag write: %s\n' "$*" >&2
                return 1
            }
            echo PATCH >> "$WRITE_LOG"
            if [[ ${FAIL_REF_UPDATE:-0} == 1 ]]; then
                printf 'gh: Resource not accessible by integration %s (HTTP 403)\n' "$GH_TOKEN" >&2
                return 1
            fi
            if [[ -n ${REMOTE_STATE:-} ]]; then printf '%s\n' "$RELEASE_SHA" > "$REMOTE_STATE/tag-sha"; fi
            after_write ref
            ;;
        'release edit')
            [[ -n ${REMOTE_ASSETS:-} ]] || return 1
            local notes="$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md"
            cmp -s -- <(printf '%s\0' "$@") <(printf '%s\0' release edit latest-main --repo "$GITHUB_REPOSITORY" \
                --target "$RELEASE_SHA" --title "Sidenote latest $RELEASE_TAG" --notes-file "$notes" \
                --draft=false --prerelease --latest=false) || {
                printf 'Unexpected Latest release edit: %s\n' "$*" >&2
                return 1
            }
            printf 'Latest build %s from main commit %s.\n\n## Verify your download\n\n%s\n' "$RELEASE_TAG" "$RELEASE_SHA" \
                'Download `SHA256SUMS` from the same release, then run `Get-FileHash <file> -Algorithm SHA256` in PowerShell and compare the result with the matching line in `SHA256SUMS`.' |
                cmp -- - "$notes" || return 1
            echo edit >> "$WRITE_LOG"
            if [[ ${FAIL_METADATA_EDIT:-0} == 1 ]]; then
                echo 'Simulated failed metadata edit' >&2
                return 1
            fi
            if [[ -n ${REMOTE_STATE:-} ]]; then
                printf 'Sidenote latest %s\n' "$RELEASE_TAG" > "$REMOTE_STATE/title" || return 1
                cp -- "$notes" "$REMOTE_STATE/notes" || return 1
            fi
            after_write metadata
            ;;
        *) echo "Unexpected GitHub call: $*" >&2; return 1 ;;
    esac
}
export -f gh curl respond asset_inventory mock_upload after_write

sort() {
    if [[ ${FAIL_RETENTION_SORT:-0} == 1 ]]; then
        echo 'Simulated failed retention sort' >&2
        return 1
    fi
    command sort "$@"
}
export -f sort

run_case() {
    local name=$1 expected_exit=$2 expected_output=$3 expected_writes=$4
    local status=0 output writes
    shift 4
    output=$(MAIN_STATUS=$1 TAG_RESPONSE=$2 LATEST_STATUS=$3 RELEASE_STATE=$4 PUBLISHED_VERSION=${5:-0.1.1-dev.2.main.122} \
        bash "$(dirname "$0")/release_publish.sh" 2>&1) || status=$?
    writes=$(awk '/^Would run:/ {
        if ($4 == "release") print $5
        else if ($4 == "api" && $5 == "-X") print $6
        else print $0
    }' <<< "$output" | paste -sd ',' -)
    if [[ $status != "$expected_exit" || $output != *"$expected_output"* || $writes != "$expected_writes" ]]; then
        printf '%s failed (exit %s, writes %s):\n%s\n' "$name" "$status" "$writes" "$output" >&2
        exit 1
    fi
    echo "Passed: $name"
}

run_case 'main advanced after the candidate' 0 'Would run:' upload,upload,upload,PATCH,edit ahead exact ahead exists
run_case 'published Dev version is higher despite a lower main number' 0 'older than published Latest' '' ahead exact ahead exists 0.1.1-dev.3.main.1
run_case 'published core version is higher despite a lower Dev number' 0 'older than published Latest' '' ahead exact ahead exists 0.1.2-dev.0.main.1
run_case 'identical complete release skips' 0 'Latest already publishes the proved package' '' ahead exact identical complete
run_case 'identical interrupted draft finishes' 0 '--draft=false' edit ahead exact identical draft
run_case 'identical public release with stale metadata finishes' 0 '--draft=false' edit ahead exact identical incomplete
run_case 'equal public package with stale tag finishes' 0 '--draft=false' PATCH,edit ahead exact ahead incomplete 0.1.1-dev.2.main.135
run_case 'identical draft with mismatched package fails' 1 'differs from the proved package' '' ahead exact identical bad-digest
run_case 'identical tag without a release fails' 1 'its release is missing' '' ahead exact identical missing
run_case 'candidate is older than Latest' 0 'behind relative to latest-main' '' ahead exact behind exists
run_case 'candidate diverged from Latest' 0 'diverged relative to latest-main' '' ahead exact diverged exists
run_case 'candidate is outside main history' 0 'outside main history' '' diverged absent error missing
run_case 'candidate is ahead of main' 0 'outside main history' '' behind absent error missing
run_case 'first Latest publish at main head' 0 'Would run: gh release create latest-main' create,upload,upload,upload,edit identical prefix error missing
run_case 'tag exists without a release' 0 'Would run: gh release create latest-main' create,upload,upload,upload,PATCH,edit ahead exact ahead missing
run_case 'release exists without a tag' 0 'Would run:' upload,upload,upload,POST,edit ahead absent error exists
run_case 'main compare API failed' 1 'Failed to compare' '' error absent error missing
run_case 'Latest compare API failed' 1 'Failed to compare' '' ahead exact error exists
run_case 'Latest tag lookup failed' 1 'Failed to look up the latest-main tag' '' ahead error error exists
run_case 'matching-refs response is an object' 1 'Malformed latest-main tag lookup response' '' ahead '{"ref":"refs/tags/latest-main"}' error exists
run_case 'matching-refs entry is a string' 1 'Malformed latest-main tag lookup response' '' ahead '["refs/tags/latest-main"]' error exists
run_case 'matching-refs entry lacks ref' 1 'Malformed latest-main tag lookup response' '' ahead '[{}]' error exists
run_case 'matching-refs entry has a non-string ref' 1 'Malformed latest-main tag lookup response' '' ahead '[{"ref":7}]' error exists
run_case 'published feed download failed' 1 'Failed to download the published Latest feed' '' ahead exact ahead exists error

run_case 'published feed cannot be parsed' 1 'Could not identify the published Latest package version' '' ahead exact ahead exists malformed
run_case 'published feed contains multiple JSON documents' 1 'Could not identify the published Latest package version' '' ahead exact ahead exists multiple
run_case 'published feed download failed for an identical tag' 1 'Failed to download the published Latest feed' '' ahead exact identical complete error
run_case 'Latest inventory API failed' 1 'Failed to list Latest assets' '' ahead exact ahead inventory-error
run_case 'Latest inventory has no response' 1 'Malformed Latest asset inventory' '' ahead exact ahead inventory-no-response
run_case 'Latest inventory entry lacks asset fields' 1 'Malformed Latest asset inventory' '' ahead exact ahead inventory-malformed
run_case 'Latest inventory has duplicate asset names' 1 'Malformed Latest asset inventory' '' ahead exact ahead inventory-duplicate
run_case 'absent feed without a retained full package' 1 'No usable retained Latest full package' '' ahead exact ahead inventory-empty
run_case 'absent feed with only a malformed full package and a delta' 1 'No usable retained Latest full package' '' ahead exact ahead inventory-no-full

prepare_artifact() {
    local dir=$1 version=${2#v} kind file name hash
    mkdir "$dir"
    printf 'full package %s\n' "$version" > "$dir/sidenote-$version-latest-full.nupkg"
    if [[ ${3:-} == delta ]]; then
        printf 'delta package %s\n' "$version" > "$dir/sidenote-$version-latest-delta.nupkg"
    fi
    printf 'installer %s\n' "$version" > "$dir/sidenote-latest-Setup.exe"
    for kind in Full Delta; do
        name="sidenote-$version-latest-${kind,,}.nupkg"
        file="$dir/$name"
        [[ -f $file ]] || continue
        hash=$(sha256sum -- "$file")
        jq -cn --arg version "$version" --arg type "$kind" --arg name "$name" \
            --arg hash "${hash%% *}" --argjson size "$(wc -c < "$file")" \
            '{Type:$type,PackageId:"sidenote",Version:$version,FileName:$name,Size:$size,SHA256:$hash}'
    done | jq -s '{Assets:.}' > "$dir/releases.latest.json"
    (cd "$dir" && sha256sum -- * > SHA256SUMS)
}

seed_notes() {
    printf 'Latest build %s from main commit %s.\n\n## Verify your download\n\n%s\n' "$1" "$2" \
        'Download `SHA256SUMS` from the same release, then run `Get-FileHash <file> -Algorithm SHA256` in PowerShell and compare the result with the matching line in `SHA256SUMS`.'
}

run_recovery_case() {
    local name=$1 candidate=$2 candidate_tag=$3 damage=$4
    local expected_exit=$5 expected_output=$6 expected_writes=$7
    local output status=0
    local remote="$tmp/remote-$damage" log="$tmp/writes-$damage"
    local full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    local candidate_sha=$RELEASE_SHA candidate_version=${candidate_tag#v}
    if [[ $candidate_tag != "$RELEASE_TAG" ]]; then
        candidate_sha=fedcba9876543210fedcba9876543210fedcba98
    fi
    local rolling_uploads=$'upload sidenote-latest-Setup.exe\nupload SHA256SUMS\nupload releases.latest.json'

    mkdir "$remote"
    cp -- "$tmp/older"/* "$remote/"
    : > "$log"
    output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
        ASSET_DIR="$tmp/proved" REMOTE_ASSETS="$remote" WRITE_LOG="$log" FAIL_FEED_UPLOAD=1 \
        bash "$(dirname "$0")/release_publish.sh" 2>&1) || status=$?
    if [[ $status != 1 || $output != *'Simulated failed feed upload after deletion'* ||
        $(<"$log") != "upload $full"$'\n'"$rolling_uploads" ||
        -e $remote/releases.latest.json || ! -f $remote/$full ]]; then
        printf '%s did not reproduce the deleted feed (exit %s):\n%s\n' "$name" "$status" "$output" >&2
        exit 1
    fi

    case $damage in
        package) echo corrupted > "$remote/$full" ;;
        installer) echo corrupted > "$remote/sidenote-latest-Setup.exe" ;;
        delta) echo corrupted > "$remote/sidenote-$candidate_version-latest-delta.nupkg" ;;
        checksum)
            : > "$log"
            status=0
            output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
                ASSET_DIR="$candidate" RELEASE_TAG="$candidate_tag" RELEASE_SHA="$candidate_sha" \
                REMOTE_ASSETS="$remote" WRITE_LOG="$log" FAIL_CHECKSUM_UPLOAD=1 \
                bash "$(dirname "$0")/release_publish.sh" 2>&1) || status=$?
            if [[ $status != 1 || $output != *'Simulated failed checksum upload after deletion'* ||
                $(<"$log") != $'upload sidenote-latest-Setup.exe\nupload SHA256SUMS' ||
                -e $remote/SHA256SUMS || -e $remote/releases.latest.json ||
                -e $remote/sidenote-$candidate_version-latest-full.nupkg || ! -f $remote/$full ]]; then
                printf '%s did not preserve the recovery floor (exit %s):\n%s\n' "$name" "$status" "$output" >&2
                cat "$log" >&2
                exit 1
            fi
            ;;
    esac
    : > "$log"
    status=0
    output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
        ASSET_DIR="$candidate" RELEASE_TAG="$candidate_tag" RELEASE_SHA="$candidate_sha" \
        REMOTE_ASSETS="$remote" WRITE_LOG="$log" \
        bash "$(dirname "$0")/release_publish.sh" 2>&1) || status=$?
    if [[ $status != "$expected_exit" || $output != *"$expected_output"* || $(<"$log") != "$expected_writes" ]]; then
        printf '%s failed (exit %s):\n%s\n' "$name" "$status" "$output" >&2
        cat "$log" >&2
        exit 1
    fi
    if [[ -n $expected_writes ]]; then
        cmp -- "$candidate/releases.latest.json" "$remote/releases.latest.json"
    else
        [[ ! -e $remote/releases.latest.json ]]
    fi
    echo "Passed: $name"
}

older_tag=v0.1.1-dev.1.main.999
newer_tag=v0.1.1-dev.2.main.136
prepare_artifact "$tmp/older" "$older_tag"
prepare_artifact "$tmp/proved" "$RELEASE_TAG"
prepare_artifact "$tmp/newer" "$newer_tag" delta
newer_writes=$(printf '%s\n' 'upload sidenote-latest-Setup.exe' 'upload SHA256SUMS' \
    "upload sidenote-${newer_tag#v}-latest-delta.nupkg" "upload sidenote-${newer_tag#v}-latest-full.nupkg" \
    'upload releases.latest.json' PATCH edit)
run_recovery_case 'same candidate repairs the deleted feed' "$tmp/proved" "$RELEASE_TAG" equal \
    0 'Rolling latest-main release branch: exists' $'upload releases.latest.json\nPATCH\nedit'
run_recovery_case 'higher candidate recovers the deleted feed' "$tmp/newer" "$newer_tag" higher \
    0 'Rolling latest-main release branch: exists' "$newer_writes"
run_recovery_case 'higher candidate retries after a shared upload fails' "$tmp/newer" "$newer_tag" checksum \
    0 'Rolling latest-main release branch: exists' "$newer_writes"
run_recovery_case 'higher candidate checks delta collisions before any upload' "$tmp/newer" "$newer_tag" delta \
    1 'differs from the proved package' ''
run_recovery_case 'lower candidate cannot repair the deleted feed' "$tmp/older" "$older_tag" lower \
    0 'older than published Latest v0.1.1-dev.2.main.135' ''
run_recovery_case 'mismatched retained full package cannot repair the feed' "$tmp/proved" "$RELEASE_TAG" package \
    1 'differs from the proved package' ''
run_recovery_case 'mismatched retained installer cannot repair the feed' "$tmp/proved" "$RELEASE_TAG" installer \
    1 'differs from the proved package' ''

run_retention_attempt() {
    local expected_exit=$1 expected_output=$2 expected_writes=$3 output status=0
    shift 3
    : > "$log"
    output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
        ASSET_DIR="$tmp/proved" REMOTE_ASSETS="$remote" REMOTE_STATE="$state" WRITE_LOG="$log" \
        env "$@" bash "$(dirname "$0")/release_publish.sh" 2>&1) || status=$?
    if [[ $status != "$expected_exit" || $output != *"$expected_output"* || $(<"$log") != "$expected_writes" ||
        $output == *fixture-redaction-canary* || ( $status != 0 && $output == *'Latest publish completed'* ) ]]; then
        printf '%s failed (exit %s):\n%s\n' "$name" "$status" "${output//fixture-redaction-canary/[redacted]}" >&2
        cat "$log" >&2
        exit 1
    fi
}

run_retention_case() {
    local name=$1 failure=$2
    local remote="$tmp/assets-$failure" state="$tmp/state-$failure" log="$tmp/write-log-$failure"
    local old_sha=abcdef0123456789abcdef0123456789abcdef01
    local old_title='Sidenote latest v0.1.1-dev.2.main.134' old_notes
    local oldest=sidenote-0.1.1-dev.2.main.132-latest-full.nupkg pending=releases.latest.json.pending
    local full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    local feed_upload='upload releases.latest.json' finish=$'PATCH\nedit'
    local uploads="upload $full"$'\nupload sidenote-latest-Setup.exe\nupload SHA256SUMS\n'"$feed_upload"
    local delete_oldest="delete-asset $oldest" cleanup
    local -a retained
    cleanup="$delete_oldest"$'\n'"delete-asset $pending"

    mkdir "$remote" "$state"
    cp -- "$tmp/retained-134"/* "$tmp/retained-133"/*.nupkg "$tmp/retained-132"/*.nupkg "$remote/"
    touch "$remote/$pending"
    printf '%s\n' "$old_sha" > "$state/tag-sha"
    printf '%s\n' "$old_title" > "$state/title"
    seed_notes v0.1.1-dev.2.main.134 "$old_sha" > "$state/notes"
    old_notes=$(<"$state/notes")
    retained=("$remote"/*.nupkg)
    [[ ${#retained[@]} == 3 && -f $remote/$oldest ]]

    case $failure in
        feed)
            run_retention_attempt 1 'Simulated failed feed upload after deletion' "$uploads" FAIL_FEED_UPLOAD=1
            [[ ! -e $remote/releases.latest.json && $(<"$state/tag-sha") == "$old_sha" &&
                $(<"$state/title") == "$old_title" && $(<"$state/notes") == "$old_notes" ]]
            ;;
        delete)
            run_retention_attempt 1 'Simulated failed asset deletion' "$uploads"$'\n'"$finish"$'\n'"$delete_oldest" FAIL_ASSET_DELETE=1
            cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
            [[ $(<"$state/tag-sha") == "$RELEASE_SHA" && $(<"$state/title") == "Sidenote latest $RELEASE_TAG" ]]
            cmp -- "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" "$state/notes"
            ;;
        edit)
            run_retention_attempt 1 'Simulated failed metadata edit' "$uploads"$'\n'"$finish" FAIL_METADATA_EDIT=1
            cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
            [[ $(<"$state/tag-sha") == "$RELEASE_SHA" &&
                $(<"$state/title") == "$old_title" && $(<"$state/notes") == "$old_notes" ]]
            ;;
    esac
    retained=("$remote"/*.nupkg)
    [[ ${#retained[@]} == 4 && -f $remote/$full && -f $remote/$oldest && -f $remote/$pending ]]

    case $failure in
        feed) run_retention_attempt 0 'Rolling latest-main release branch: exists' "$feed_upload"$'\n'"$finish"$'\n'"$cleanup" ;;
        delete) run_retention_attempt 0 'Latest already publishes the proved package' "$cleanup" ;;
        edit) run_retention_attempt 0 'Rolling latest-main release branch: exists' $'edit\n'"$cleanup" ;;
    esac
    retained=("$remote"/*.nupkg)
    [[ ${#retained[@]} == 3 && -f $remote/$full && ! -e $remote/$oldest && ! -e $remote/$pending &&
        -f $remote/sidenote-0.1.1-dev.2.main.133-latest-full.nupkg &&
        -f $remote/sidenote-0.1.1-dev.2.main.134-latest-full.nupkg ]]
    [[ $(<"$state/tag-sha") == "$RELEASE_SHA" && $(<"$state/title") == "Sidenote latest $RELEASE_TAG" ]]
    cmp -- "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" "$state/notes"
    cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
    echo "Passed: $name"
}

for build in 132 133 134; do
    prepare_artifact "$tmp/retained-$build" "v0.1.1-dev.2.main.$build"
done
run_retention_case 'same-version feed repair restores three retained builds' feed
run_retention_case 'completed release retries failed asset deletion' delete
run_retention_case 'release retries metadata edit after moving the tag' edit

run_completed_retention_case() {
    local name=$1 failure=$2
    local remote="$tmp/assets-$failure" state="$tmp/state-$failure" log="$tmp/write-log-$failure"
    local prefix=sidenote-0.1.1-dev.2.main full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    local build candidate_tag candidate_dir later_full delta
    local -a expected_assets=(SHA256SUMS releases.latest.json sidenote-latest-Setup.exe "$full")
    mkdir "$remote" "$state"
    cp -- "$tmp/retained-134"/* "$tmp/retained-133"/*.nupkg "$remote/"
    echo abcdef0123456789abcdef0123456789abcdef01 > "$state/tag-sha"
    echo 'Sidenote latest v0.1.1-dev.2.main.134' > "$state/title"
    seed_notes v0.1.1-dev.2.main.134 "$(<"$state/tag-sha")" > "$state/notes"
    run_retention_attempt 0 'Rolling latest-main release branch: exists' \
        "upload $full"$'\nupload sidenote-latest-Setup.exe\nupload SHA256SUMS\nupload releases.latest.json\nPATCH\nedit'

    case $failure in
        later-fulls)
            for build in 136 137 138; do
                candidate_tag="v0.1.1-dev.2.main.$build"
                candidate_dir="$tmp/interrupted-$build"
                later_full="$prefix.$build-latest-full.nupkg"
                delta=
                if [[ $build == 137 ]]; then
                    prepare_artifact "$candidate_dir" "$candidate_tag" delta
                    delta="upload $prefix.$build-latest-delta.nupkg"$'\n'
                else
                    prepare_artifact "$candidate_dir" "$candidate_tag"
                fi
                run_retention_attempt 1 'Simulated failed upload of sidenote-latest-Setup.exe' \
                    "${delta}upload $later_full"$'\nupload sidenote-latest-Setup.exe' \
                    ASSET_DIR="$candidate_dir" RELEASE_TAG="$candidate_tag" \
                    RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98 FAIL_UPLOAD_NAME=sidenote-latest-Setup.exe
            done
            run_retention_attempt 0 'Latest already publishes the proved package' \
                "$(printf 'delete-asset %s\n' "$prefix."{136,134,133}-latest-full.nupkg)"
            expected_assets+=("$prefix."{137,138}-latest-full.nupkg "$prefix.137-latest-delta.nupkg")
            ;;
        orphan-delta)
            later_full="$prefix.136-latest-full.nupkg"
            delta="$prefix.136-latest-delta.nupkg"
            run_retention_attempt 1 "Simulated failed upload of $later_full" "upload $delta"$'\n'"upload $later_full" \
                ASSET_DIR="$tmp/newer" RELEASE_TAG="$newer_tag" \
                RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98 FAIL_UPLOAD_NAME="$later_full"
            run_retention_attempt 0 'Latest already publishes the proved package' "delete-asset $delta"
            expected_assets+=("$prefix."{133,134}-latest-full.nupkg)
            ;;
        sort)
            cp -- "$tmp/retained-132"/*.nupkg "$remote/"
            touch "$remote/releases.latest.json.pending"
            run_retention_attempt 1 'Simulated failed retention sort' '' FAIL_RETENTION_SORT=1
            expected_assets+=("$prefix."{132,133,134}-latest-full.nupkg releases.latest.json.pending)
            ;;
    esac

    diff -u <(printf '%s\n' "${expected_assets[@]}" | LC_ALL=C sort) \
        <(cd "$remote" && printf '%s\n' * | LC_ALL=C sort)
    [[ $(<"$state/tag-sha") == "$RELEASE_SHA" && $(<"$state/title") == "Sidenote latest $RELEASE_TAG" ]]
    cmp -- "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" "$state/notes"
    cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
    echo "Passed: $name"
}

run_completed_retention_case 'completed release keeps its full package after later publishes fail' later-fulls
run_completed_retention_case 'orphan delta does not evict a retained full package' orphan-delta
run_completed_retention_case 'retention sort failure stops before release writes' sort

seed_readback_case() {
    mkdir -- "$remote" "$state"
    cp -- "$tmp/retained-134"/* "$tmp/retained-"{132,133}/*.nupkg "$remote/"
    : > "$remote/releases.latest.json.pending"
    echo "$old_sha" > "$state/tag-sha"
    echo 'Sidenote latest v0.1.1-dev.2.main.134' > "$state/title"
    seed_notes v0.1.1-dev.2.main.134 "$old_sha" > "$state/notes"
}

matches_generation() {
    local dir=$1 version=$2 target=$3 asset
    [[ $(<"$state/tag-sha") == "$target" && $(<"$state/title") == "Sidenote latest $version" ]] || return 1
    cmp -s -- "$state/notes" <(seed_notes "$version" "$target") || return 1
    for asset in "$dir"/*; do cmp -s -- "$asset" "$remote/${asset##*/}" || return 1; done
}

readback_cases() {
    local name=ref-update-403-restores-previous old_sha=abcdef0123456789abcdef0123456789abcdef01
    local remote="$tmp/readback-$name" state="$tmp/state-$name" log="$tmp/log-$name"
    local candidate="$tmp/readback-candidate" file observed= boundary generation operation fault
    local full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg" delta="sidenote-${RELEASE_TAG#v}-latest-delta.nupkg"
    local setup=sidenote-latest-Setup.exe sums=SHA256SUMS feed=releases.latest.json
    local oldest=sidenote-0.1.1-dev.2.main.132-latest-full.nupkg pending=releases.latest.json.pending writes
    local -a refusal=()
    prepare_artifact "$candidate" "$RELEASE_TAG" delta
    writes=$(printf 'upload %s\n' "$delta" "$full" "$setup" "$sums" "$feed")
    seed_readback_case
    run_retention_attempt 1 \
        $'Update Latest tag ref failed.\ngh: Resource not accessible by integration [redacted] (HTTP 403)\nPrevious Latest generation restored and verified.' \
        "$writes"$'\nPATCH\n'"$(printf 'upload %s\n' "$setup" "$sums" "$feed")" \
        ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 GH_TOKEN=fixture-redaction-canary
    matches_generation "$tmp/retained-134" v0.1.1-dev.2.main.134 "$old_sha"
    echo "Passed: $name"
    name=ref-update-403-recovery-refused
    remote="$tmp/restore-refused" state="$tmp/state-restore-refused" log="$tmp/log-restore-refused"
    seed_readback_case
    run_retention_attempt 1 'Previous Latest generation could not be restored and verified.' \
        "$writes"$'\nPATCH\n'"upload $setup" ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 \
        GH_TOKEN=fixture-redaction-canary FAIL_RESTORE_NAME="$setup"
    [[ $(<"$state/tag-sha") == "$old_sha" && -f $remote/$oldest ]]
    echo "Passed: $name"

    for fault in "$feed" "$setup" "$sums" "$full" "$delta" tag notes title stale download; do
        name="public-readback-detects-mismatch:$fault"
        remote="$tmp/readback-$fault" state="$tmp/state-$fault" log="$tmp/log-$fault"
        seed_readback_case
        run_retention_attempt 1 'Public Latest readback failed' "$writes"$'\nPATCH\nedit' ASSET_DIR="$candidate" \
            READBACK_FAULT="$fault" STALE_FEED="$tmp/retained-134/releases.latest.json"
        [[ -f $remote/$oldest && -f $remote/$pending ]]
        echo "Passed: $name"
    done
    name=complete-and-retry
    remote="$tmp/readback-complete" state="$tmp/state-complete" log="$tmp/log-complete"
    seed_readback_case
    run_retention_attempt 0 'Latest publish completed' \
        "$writes"$'\nPATCH\nedit\n'"delete-asset $oldest"$'\n'"delete-asset $pending" ASSET_DIR="$candidate" ANNOTATED_REF=1
    run_retention_attempt 0 'Latest already publishes the proved package' '' ASSET_DIR="$candidate"
    run_retention_attempt 1 'Public Latest readback failed' '' ASSET_DIR="$candidate" READBACK_FAULT="$setup"
    echo "Passed: $name"

    while IFS='|' read -r boundary generation operation; do
        name="death-after-each-write:$boundary"
        file=${boundary//:/-}
        remote="$tmp/death-$file" state="$tmp/death-state-$file" log="$tmp/death-log-$file"
        seed_readback_case
        if [[ $boundary == "restore-clobber:$setup" ]]; then
            observed="$writes"$'\nPATCH'
            refusal=(FAIL_REF_UPDATE=1 GH_TOKEN=fixture-redaction-canary)
        fi
        if [[ -n $operation ]]; then observed="${observed:+$observed$'\n'}$operation"; fi
        run_retention_attempt 137 'Rolling latest-main release branch: exists' "$observed" \
            ASSET_DIR="$candidate" DEATH_AT="$boundary" "${refusal[@]}"
        case $generation in
            old) matches_generation "$tmp/retained-134" v0.1.1-dev.2.main.134 "$old_sha" ;;
            new) matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA" ;;
            partial)
                if matches_generation "$tmp/retained-134" v0.1.1-dev.2.main.134 "$old_sha" ||
                    matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"; then
                    echo "$name did not reach the expected partial state." >&2
                    exit 1
                fi ;;
        esac
        echo "Passed: $name ($generation)"
    done <<BOUNDARIES
upload:$delta|old|upload $delta
upload:$full|old|upload $full
clobber:$setup|partial|upload $setup
upload:$setup|partial|
clobber:$sums|partial|upload $sums
upload:$sums|partial|
clobber:$feed|partial|upload $feed
upload:$feed|partial|
ref|partial|PATCH
metadata|new|edit
delete:$oldest|new|delete-asset $oldest
delete:$pending|new|delete-asset $pending
restore-clobber:$setup|partial|upload $setup
restore-upload:$setup|partial|
restore-clobber:$sums|partial|upload $sums
restore-upload:$sums|partial|
restore-clobber:$feed|partial|upload $feed
restore-upload:$feed|old|
BOUNDARIES
}

readback_cases
