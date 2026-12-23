#!/usr/bin/env bash
set -euo pipefail

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
mkdir "$tmp/assets"
touch "$tmp/assets"/{sidenote-0.1.1-dev.2.main.135-latest-full.nupkg,sidenote-latest-Setup.exe,releases.latest.json}
(cd "$tmp/assets" && sha256sum -- * > SHA256SUMS)
export RUNNER_TEMP="$tmp" ASSET_DIR="$tmp/assets" DRY_RUN=1
export RELEASE_TAG=v0.1.1-dev.2.main.135 RELEASE_SHA=0123456789abcdef0123456789abcdef01234567
export GITHUB_EVENT_NAME=schedule GITHUB_REF=refs/heads/main GITHUB_REPOSITORY=fixture/sidenote
export publisher="$(dirname "$0")/release_publish.sh"

publish() {
    # Latest publishes carry the frozen CI selection; derive it from the case's tag unless the case sets an intent.
    if [[ -z ${RELEASE_INTENT+x} ]]; then
        local version=${RELEASE_TAG#v}
        export RELEASE_INTENT=manual-latest RELEASE_VERSION=${RELEASE_VERSION-$version} \
            RELEASE_LATEST_BASE=${RELEASE_LATEST_BASE-${version%.main.*}} RELEASE_CI_RUN_NUMBER=${RELEASE_CI_RUN_NUMBER-${version##*.main.}} \
            RELEASE_CI_SHA=${RELEASE_CI_SHA-$RELEASE_SHA} RELEASE_CI_RUN_ID=${RELEASE_CI_RUN_ID-2864} RELEASE_CI_ATTEMPT=${RELEASE_CI_ATTEMPT-1}
    fi
    bash "$publisher" "$@"
}
export -f publish

respond() {
    if [[ $1 == error ]]; then
        echo 'Simulated GitHub API error' >&2
        return 1
    fi
    printf '%s\n' "$1"
}

asset_inventory() {
    local asset digest id
    for asset; do
        digest=$(sha256sum -- "$asset") || return 1
        if [[ $RELEASE_STATE == bad-digest && $asset == *.nupkg ]]; then
            digest=$(printf '%064d' 0)
        fi
        id=$(stat -c %i -- "$asset") || return 1
        jq -cn --arg name "${asset##*/}" --arg digest "sha256:${digest%% *}" --argjson id "$id" '{$name,$digest,$id}' || return 1
    done | jq -s '{assets: .}'
}

after_write() {
    if [[ ${DEATH_AT:-} == "$1" ]]; then kill -KILL "$$"; fi
}

mock_upload() {
    local asset name boundary replace=${*: -1}
    [[ $1 != */previous/* || $# == 4 ]] || return 1
    while [[ $1 != --repo ]]; do
        asset=$1
        name=${asset##*/}
        boundary=
        if [[ $asset == */previous/* ]]; then boundary=restore-; fi
        if [[ $asset == */restored-shared/* ]]; then boundary=interrupted-restore-; fi
        printf 'upload %s\n' "$name" >> "$WRITE_LOG"
        if [[ $name == "${FAIL_UPLOAD_NAME:-}" ]]; then
            echo "gh: Simulated failed upload of $name" >&2
            return 1
        fi
        if [[ -e $REMOTE_ASSETS/$name ]]; then
            [[ $replace == --clobber ]] || return 1
            if [[ -n ${STALE_ALIAS_MANIFEST:-} ]]; then
                # Keep replaced inodes alive so a restore upload must have a fresh mock ID.
                ln -- "$REMOTE_ASSETS/$name" "$REMOTE_STATE/${boundary}replaced-$name" || return 1
            fi
            rm -- "$REMOTE_ASSETS/$name" || return 1
            after_write "${boundary}clobber:$name"
            if [[ $boundary == restore- && -n ${RESTORE_HEADER:-} ]]; then
                printf 'gh: %s: Bearer fixture-header-canary%s\n' "$RESTORE_HEADER" "${RESTORE_HEADER_STATUS:-}" >&2
                return 1
            fi
            if [[ $name == releases.latest.json && ${FAIL_FEED_UPLOAD:-0} == 1 ]]; then
                echo 'gh: Simulated failed feed upload after deletion' >&2
                return 1
            fi
            if [[ $name == SHA256SUMS && ${FAIL_CHECKSUM_UPLOAD:-0} == 1 ]]; then
                printf 'HTTP 422: Simulated failed checksum upload after deletion %.250d fixture-length-canary (https://uploads.github.com/fixture)\n' 0 >&2
                return 1
            fi
        fi
        cp -- "$asset" "$REMOTE_ASSETS/" || return 1
        after_write "${boundary}upload:$name"
        if [[ $boundary == restore- && ${REFUSAL_CHANGE:-} == restore-next ]]; then echo 2 > "$REMOTE_STATE/release-id"; fi
        shift
    done
}

curl() {
    [[ $1 == --disable && -z $GH_TOKEN$GITHUB_TOKEN$GH_ENTERPRISE_TOKEN$GITHUB_ENTERPRISE_TOKEN &&
        "${*,,}" != *authorization:* ]] || return 1
    local url=${*: -1}
    if [[ ${ANONYMOUS_API_READS_REFUSED:-0} == 1 && ${MOCK_AUTHENTICATED:-0} != 1 &&
        $url == https://api.github.com/* ]]; then return 22; fi
    local name title="Sidenote latest $RELEASE_TAG" target=$RELEASE_SHA
    name=${url##*/}
    local notes="$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" fault= inventory release_id=1 tag_id=1111111111111111111111111111111111111111
    if [[ -n ${REMOTE_STATE:-} ]]; then
        title=$(<"$REMOTE_STATE/title")
        target=$(<"$REMOTE_STATE/tag-sha")
        notes="$REMOTE_STATE/notes"
        [[ ! -f $REMOTE_STATE/release-id ]] || release_id=$(<"$REMOTE_STATE/release-id")
        [[ ! -f $REMOTE_STATE/tag-object ]] || tag_id=$(<"$REMOTE_STATE/tag-object")
    fi
    if [[ $target == "$RELEASE_SHA" ]]; then fault=${READBACK_FAULT:-}; fi
    if [[ $fault == delayed && -f $REMOTE_STATE/readback-pauses ]]; then fault=; fi
    if [[ $fault == changing ]]; then
        fault=sidenote-latest-Setup.exe
        if [[ -f $REMOTE_STATE/readback-pauses ]]; then fault=notes; fi
    fi
    case $url in
        https://api.github.com/repos/fixture/sidenote/releases/tags/latest-main)
            local tag_name=latest-main draft=false prerelease=true
            case $fault in
                tag-name) tag_name=other-tag ;;
                draft-flag) draft=true ;;
                prerelease-flag) prerelease=false ;;
            esac
            if [[ $fault == deadline ]]; then sleep 1; fi
            if [[ $fault == @(title|delayed|identity-drift) ]]; then title=wrong; fi
            if [[ $fault == @(notes|identity-drift|deadline) ]]; then notes=/dev/null; fi
            inventory=$(asset_inventory "$REMOTE_ASSETS"/*) || return 1
            if [[ $fault == inventory-id ]]; then
                inventory=$(jq -c '(.assets[]|select(.name=="sidenote-latest-Setup.exe").id) = 0' <<< "$inventory") || return 1
            elif [[ $fault == inventory-stale ]]; then
                inventory=$(jq -c '(.assets[]|select(.name=="sidenote-latest-Setup.exe").digest) = ("sha256:" + "0"*64)' <<< "$inventory") || return 1
            elif [[ $fault == asset-replaced && -f $REMOTE_STATE/readback-setup ]]; then
                inventory=$(jq -c '(.assets[]|select(.name=="sidenote-latest-Setup.exe").id) += 10000' <<< "$inventory") || return 1
            elif [[ $fault == unknown-id:* ]]; then
                inventory=$(jq -c --arg name "${fault#*:}" '(.assets | map(.id) | max + 1) as $missing |
                    (.assets[] | select(.name == $name).id) = $missing' <<< "$inventory") || return 1
            fi
            if [[ ${SNAPSHOT_ID_CHANGE:-0} == 1 && ${MOCK_AUTHENTICATED:-0} == 1 && -f $REMOTE_STATE/snapshot-read ]]; then
                inventory=$(jq -c '(.assets[]|select(.name=="SHA256SUMS").id) += 10000' <<< "$inventory") || return 1
            fi
            if [[ $fault == duplicate-asset ]]; then
                inventory=$(jq -c '.assets += [first(.assets[] | select(.name == "sidenote-latest-Setup.exe"))]' \
                    <<< "$inventory") || return 1
            fi
            jq -cn --arg title "$title" --argjson id "$release_id" --rawfile notes "$notes" --argjson inventory "$inventory" \
                --arg tag_name "$tag_name" --argjson draft "$draft" --argjson prerelease "$prerelease" \
                '{$id,name:$title,body:$notes,$tag_name,$draft,$prerelease} + $inventory' || return 1
            if [[ ${MOCK_AUTHENTICATED:-0} == 1 && ${REFUSAL_CHANGE:-} == transport && -f $REMOTE_STATE/ref-refused ]]; then return 1; fi
            [[ $fault != metadata-transport || ! -f $REMOTE_STATE/readback-setup ]] ;;
        https://api.github.com/repos/fixture/sidenote/git/ref/tags/latest-main)
            if [[ $fault == deadline ]]; then
                : > "$REMOTE_STATE/readback-tag-stalled"
                sleep 20
            fi
            if [[ $fault == @(tag|identity-drift) ]]; then target=abcdef0123456789abcdef0123456789abcdef01; fi
            if [[ ${ANNOTATED_REF:-0} == 1 ]]; then
                if [[ $fault == annotated-ref-replaced && -f $REMOTE_STATE/readback-setup ]]; then
                    tag_id=2222222222222222222222222222222222222222
                fi
                jq -cn --arg sha "$tag_id" '{object:{$sha,type:"tag"}}'
                return $?
            fi
            jq -cn --arg sha "$target" '{object:{sha:$sha,type:"commit"}}' ;;
        https://api.github.com/repos/fixture/sidenote/git/tags/1111111111111111111111111111111111111111|\
        https://api.github.com/repos/fixture/sidenote/git/tags/2222222222222222222222222222222222222222)
            jq -cn --arg sha "$target" '{object:{sha:$sha,type:"commit"}}' ;;
        https://github.com/fixture/sidenote/releases/tag/latest-main)
            [[ ${MOCK_AUTHENTICATED:-0} != 1 ]] || return 1
            if [[ -n ${REMOTE_STATE:-} ]]; then printf 'anonymous\n' >> "$REMOTE_STATE/release-page-reads"; fi
            if [[ ${RELEASE_PAGE_FAULT:-0} == 1 ]]; then
                while (( $# > 1 )); do
                    if [[ $1 == --dump-header ]]; then
                        printf '%s\r\n' 'HTTP/2 302' 'x-ratelimit-remaining: 41' '' 'HTTP/2 403' \
                            'set-cookie: fixture-header-canary' 'X-RateLimit-Limit: 60' 'x-ratelimit-remaining: 0' '' > "$2"
                    fi
                    shift
                done
                return 22
            fi
            printf 'Latest release page\n' ;;
        https://api.github.com/repos/fixture/sidenote/releases/assets/*|\
        https://github.com/fixture/sidenote/releases/download/latest-main/*)
            if [[ $url == https://api.github.com/* ]]; then
                local id=$name asset accept=
                while (( $# > 1 )); do
                    if [[ $1 == -H && $2 == Accept:* ]]; then accept=$2; fi
                    shift
                done
                [[ $id =~ ^[1-9][0-9]*$ && $accept == 'Accept: application/octet-stream' ]] || return 1
                name=
                for asset in "$REMOTE_ASSETS"/*; do
                    [[ $(stat -c %i -- "$asset") == "$id" ]] || continue
                    [[ -z $name ]] || return 1
                    name=${asset##*/}
                done
                if [[ -z $name ]]; then
                    if [[ $fault == unknown-id:* ]]; then : > "$REMOTE_STATE/unknown-id-request"; fi
                    return 1
                fi
                if [[ -n ${STALE_ALIAS_MANIFEST:-} && -s $WRITE_LOG ]]; then
                    printf '%s %s\n' "$id" "$name" >> "$REMOTE_STATE/asset-id-reads"
                fi
            elif [[ -n ${PUBLIC_DOWNLOAD_FAULT:-} && $name == *-latest-full.nupkg && "$*" == *--dump-header* ]]; then
                if [[ $PUBLIC_DOWNLOAD_FAULT == refused ]]; then return 22; fi
                printf 'not the proved package\n'; return
            elif [[ -n ${STALE_ALIAS_MANIFEST:-} || ${READBACK_FAULT:-} == unknown-id:* ]]; then
                printf '%s\n' "$name" >> "$REMOTE_STATE/asset-alias-reads"
                if [[ $name == SHA256SUMS && -s $WRITE_LOG && -n ${STALE_ALIAS_MANIFEST:-} ]]; then
                    cat -- "$STALE_ALIAS_MANIFEST"; return
                fi
            fi
            if [[ $fault == download && $name == sidenote-latest-Setup.exe ]]; then return 1; fi
            if [[ $fault == stale && $name == releases.latest.json ]]; then cat "$STALE_FEED"; return; fi
            if [[ $fault == wrong-checksum && $name == SHA256SUMS ]]; then
                sed -E "/  sidenote-latest-Setup\.exe$/s/^[0-9a-f]{64}/$(printf '%064d' 0)/" "$REMOTE_ASSETS/$name"
                return $?
            fi
            if [[ $fault == proved-file && $name == @(SHA256SUMS|sidenote-latest-Setup.exe) ]]; then
                cat -- "$PUBLIC_ASSET_OVERLAY/$name"
                return $?
            fi
            if [[ ${SNAPSHOT_DOWNLOAD_FAIL:-0} == 1 && ! -s $WRITE_LOG && $name == sidenote-latest-Setup.exe ]]; then
                : > "$REMOTE_STATE/snapshot-download-failed"
                return 1
            fi
            if [[ -n ${SNAPSHOT_CACHE:-} && ! -s $WRITE_LOG ]]; then cat -- "$SNAPSHOT_CACHE/$name"; return $?; fi
            if [[ $name == SHA256SUMS && ( ${SNAPSHOT_ID_CHANGE:-0} == 1 || ${SNAPSHOT_HANG:-0} == 1 ) ]]; then
                : > "$REMOTE_STATE/snapshot-read"
            fi
            cat -- "$REMOTE_ASSETS/$name" || return 1
            if [[ $fault == foreign-name && $name == SHA256SUMS ]]; then printf '%064d  foreign.nupkg\n' 0; fi
            if [[ $fault == setup-transport && $name == sidenote-latest-Setup.exe ]]; then return 1; fi
            if [[ ${REFUSAL_CHANGE:-} == restore-read && $name == SHA256SUMS && -f $REMOTE_STATE/ref-refused ]]; then
                printf '%s\n' "$name" >> "$REMOTE_STATE/restore-manifest-reads"
                printf 'mutation\n'
            fi
            if [[ $name == sidenote-latest-Setup.exe && $fault == @(asset-replaced|metadata-transport|annotated-ref-replaced) ]]; then
                : > "$REMOTE_STATE/readback-setup"
            fi
            if [[ $fault == "$name" ]]; then
                printf 'mutation\n'
                if [[ ${READBACK_FAULT:-} == changing ]]; then : > "$REMOTE_STATE/readback-setup-mismatch"; fi
            fi ;;
        *) echo 'Unexpected public Latest read.' >&2; return 1 ;;
    esac
}

check_gh() {
    case "$*" in
        'api repos/fixture/sidenote/git/matching-refs/tags/latest-main') respond "$CHECK_REFS" ;;
        'api repos/fixture/sidenote/git/tags/'*' --jq .object.sha') respond "$CHECK_TAG_TARGET" ;;
        'release view latest-main --repo fixture/sidenote --json isDraft,name,assets') respond "$CHECK_RELEASE" ;;
        'release download latest-main --repo fixture/sidenote --pattern releases.latest.json --output -') respond "$CHECK_FEED" ;;
        *) echo "Unexpected GitHub call: $*" >&2; return 1 ;;
    esac
}

gh() {
    if [[ ${GH_MOCK:-} == check ]]; then check_gh "$@"; return; fi
    case "$1 $2" in
        'api -H')
            [[ $# == 4 && $3 == 'Accept: application/octet-stream' &&
                $4 == repos/fixture/sidenote/releases/assets/* ]] || return 1
            MOCK_AUTHENTICATED=1 GH_TOKEN= GITHUB_TOKEN= GH_ENTERPRISE_TOKEN= GITHUB_ENTERPRISE_TOKEN= \
                curl --disable -H "$3" "https://api.github.com/$4" ;;
        'api repos/fixture/sidenote/releases/tags/latest-main'|'api repos/fixture/sidenote/git/ref/tags/latest-main'|'api repos/fixture/sidenote/git/tags/'*)
            [[ $# == 2 ]] || return 1
            if [[ ${SNAPSHOT_HANG:-0} == 1 && ! -s $WRITE_LOG && -f $REMOTE_STATE/snapshot-read ]]; then
                : > "$REMOTE_STATE/snapshot-hung"
                sleep 20
            fi
            MOCK_AUTHENTICATED=1 GH_TOKEN= GITHUB_TOKEN= GH_ENTERPRISE_TOKEN= GITHUB_ENTERPRISE_TOKEN= \
                curl --disable "https://api.github.com/$2" ;;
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
                echo 'gh: Simulated failed asset deletion' >&2
                return 1
            fi
            rm -- "$REMOTE_ASSETS/$4" && after_write "delete:$4"
            ;;
        'api -X')
            [[ -n ${REMOTE_ASSETS:-} ]] || return 1
            local boundary=ref
            local -a ref_args=(PATCH "repos/$GITHUB_REPOSITORY/git/refs/tags/latest-main" -f "sha=$RELEASE_SHA" -F force=true)
            if [[ $3 == POST && ${TAG_RESPONSE:-} == absent && ! -s $REMOTE_STATE/tag-sha ]]; then
                ref_args=(POST "repos/$GITHUB_REPOSITORY/git/refs" -f ref=refs/tags/latest-main -f "sha=$RELEASE_SHA")
                boundary=ref-post
                ref_args+=(--silent)
            else ref_args+=(--silent --include); fi
            cmp -- <(printf '%s\0' "$@") <(printf '%s\0' api -X "${ref_args[@]}") || return 1
            echo "$3" >> "$WRITE_LOG"
            if [[ ${FAIL_REF_UPDATE:-0} == 1 ]]; then
                case ${REFUSAL_CHANGE:-} in
                    ref) echo 2222222222222222222222222222222222222222 > "$REMOTE_STATE/tag-object" ;;
                    release) echo 2 > "$REMOTE_STATE/release-id" ;;
                    package)
                        local retained="$REMOTE_ASSETS/sidenote-0.1.1-dev.2.main.134-latest-full.nupkg"
                        cp -- "$retained" "$REMOTE_STATE/replacement" && mv -f -- "$REMOTE_STATE/replacement" "$retained" || return 1
                        ;;
                    transport|restore-read) : > "$REMOTE_STATE/ref-refused" ;;
                esac
                case ${REFUSAL_CHANGE:-} in
                    no-status) echo 'gh: transport failed' >&2; return 1 ;;
                    message) printf 'HTTP/2 500 Internal Server Error\r\n\r\n'; echo 'HTTP 403' >&2; return 1 ;;
                esac
                printf 'HTTP/2 %s Refused\r\nAuthorization: Bearer fixture-header-canary\r\nX-Fixture: fixture-extra-canary\r\n' \
                    "${REFUSAL_HTTP:-403}"
                printf '%s\r\nX-Accepted-GitHub-Permissions: contents=write\r\n\r\nfixture-body-canary\r\n' "${REFUSAL_HEADERS:-}"
                printf 'gh: Resource not accessible by integration %s (HTTP %s)\n' "$GH_TOKEN" "${REFUSAL_HTTP:-403}" >&2
                if [[ ${REFUSAL_CHANGE:-} == conflict ]]; then echo 'gh: Server error (HTTP 500)' >&2; fi
                echo 'gh: unrelated diagnostic fixture-stderr-canary' >&2
                return 1
            fi
            if [[ -n ${REMOTE_STATE:-} ]]; then printf '%s\n' "$RELEASE_SHA" > "$REMOTE_STATE/tag-sha"; fi
            after_write "$boundary"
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
                echo 'gh: Simulated failed metadata edit' >&2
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
export -f gh check_gh curl respond asset_inventory mock_upload after_write
timeout() {
    if [[ ${SNAPSHOT_HANG:-0} == 1 && $1 == -k && $2 == 1s && $3 == 25s ]]; then
        shift 3
        command timeout -k 1s 3s "$@"
    elif [[ ${READBACK_FAULT:-} == deadline && $* == *observe_latest_candidate* ]]; then
        printf '%s %s %s\n' "$1" "$2" "$3" > "$REMOTE_STATE/readback-timeout"
        shift 3
        command timeout -k 1s 4s "$@"
    else command timeout "$@"; fi
}
export -f timeout

sleep() {
    if [[ $1 == 5 && -n ${REMOTE_STATE:-} ]]; then
        rm -f -- "$REMOTE_STATE/readback-setup"
        printf '%s\n' "$1" >> "$REMOTE_STATE/readback-pauses"
    else command sleep "$@"; fi
}
export -f sleep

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
        publish 2>&1) || status=$?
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

run_manual_context_case() {
    local name=$1 expected_exit=$2 expected_output=$3 status=0 output
    output=$(bash "$publisher" --validate-manual-context 2>&1) || status=$?
    if [[ $status != "$expected_exit" || $output != "$expected_output" ]]; then
        printf '%s failed (exit %s):\n%s\n' "$name" "$status" "$output" >&2
        exit 1
    fi
    echo "Passed: $name"
}

run_case 'main advanced after the candidate' 0 'Would run:' upload,upload,upload,upload,upload,PATCH,edit ahead exact ahead exists
(
    export GITHUB_EVENT_NAME=workflow_dispatch GITHUB_REF=refs/heads/main GITHUB_RUN_NUMBER=999
    RELEASE_INTENT= run_case 'manual-dispatch-without-intent' 1 'Unexpected release tag' '' ahead exact ahead exists

    export RELEASE_INTENT=manual-latest RELEASE_LATEST_BASE=0.1.1-dev.2
    export RELEASE_CI_RUN_ID=2864 RELEASE_CI_ATTEMPT=2 RELEASE_CI_RUN_NUMBER=135 RELEASE_CI_SHA="$RELEASE_SHA"
    unset RELEASE_VERSION
    run_manual_context_case 'manual-version-required' 1 'Manual Latest package version does not match the frozen CI identity.'
    export RELEASE_VERSION=0.1.1-dev.2.main.135
    run_manual_context_case 'manual-version-handoff' 0 "Validated $RELEASE_TAG from CI run 2864 attempt 2 ($RELEASE_SHA)."
    RELEASE_VERSION=0.1.1-dev.2.main.999 RELEASE_TAG=v0.1.1-dev.2.main.999 \
        run_manual_context_case 'manual-version-mismatch' 1 \
        'Manual Latest package version does not match the frozen CI identity.'

    rm -f -- "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md"
    run_case 'manual-latest-frozen-identity' 0 'Would run:' upload,upload,upload,upload,upload,PATCH,edit ahead exact ahead exists
    grep -Fx -- "Latest build $RELEASE_TAG from main commit $RELEASE_CI_SHA." "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md"
    for field in RELEASE_CI_RUN_ID RELEASE_CI_ATTEMPT RELEASE_CI_RUN_NUMBER RELEASE_CI_SHA RELEASE_LATEST_BASE; do
        (
            unset "$field"
            run_case "manual-selection-required/$field" 1 'requires complete CI selection' '' ahead exact ahead exists
        )
    done
    RELEASE_CI_ATTEMPT=02 run_case 'manual-selection-required/malformed-attempt' 1 'requires complete CI selection' '' ahead exact ahead exists
    RELEASE_SHA=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa run_case 'manual-source-mismatch' \
        1 'source does not match' '' ahead exact ahead exists
    RELEASE_TAG=v0.1.1-dev.2.main.999 run_case 'manual-tag-mismatch' 1 'tag does not match' '' ahead exact ahead exists
    GITHUB_REF=refs/heads/topic run_case 'manual-dispatch-off-main' 1 'dispatched run on main' '' ahead exact ahead exists
    GITHUB_EVENT_NAME=pull_request DRY_RUN=0 run_case 'manual-pr-live-publish-refused' 1 \
        'requires a tag push or a scheduled or dispatched Latest run' '' ahead exact ahead exists
    DRY_RUN=0 run_case 'manual-dispatch-live-publish-reaches-the-rollback-baseline' 1 \
        'Could not verify the previous Latest rollback baseline' '' ahead exact ahead exists
)
(
    export GITHUB_EVENT_NAME=workflow_run
    RELEASE_INTENT= run_case 'main CI completion no longer previews Latest' 1 'Unexpected release tag' '' ahead exact ahead exists
    RELEASE_INTENT= DRY_RUN=0 run_case 'main CI completion no longer publishes Latest' 1 \
        'requires a tag push or a scheduled or dispatched Latest run' '' ahead exact ahead exists
    RELEASE_INTENT=manual-latest RELEASE_VERSION=0.1.1-dev.2.main.135 RELEASE_LATEST_BASE=0.1.1-dev.2 \
        RELEASE_CI_RUN_ID=2864 RELEASE_CI_ATTEMPT=1 RELEASE_CI_RUN_NUMBER=135 RELEASE_CI_SHA="$RELEASE_SHA" \
        run_case 'main CI completion cannot carry a manual Latest' 1 'scheduled or dispatched run on main' '' ahead exact ahead exists
)
RELEASE_INTENT= DRY_RUN=0 run_case 'scheduled publish requires the frozen Latest intent' 1 \
    'requires a tag push or a scheduled or dispatched Latest run' '' ahead exact ahead exists
GITHUB_REF=refs/heads/topic run_case 'scheduled Latest off main is refused' 1 'scheduled or dispatched run on main' '' ahead exact ahead exists
RELEASE_VERSION=0.1.1-dev.2.main.999 run_case 'scheduled Latest checks the frozen version' 1 'does not match the frozen CI identity' '' ahead exact ahead exists

run_check_case() {
    local name=$1 expected_exit=$2 expected_output=$3 expected_needed=$4 status=0 output
    : > "$tmp/check-output"
    output=$(GH_MOCK=check CHECK_REFS=$5 CHECK_RELEASE=${6:-error} CHECK_FEED=${7:-error} CHECK_TAG_TARGET=${8:-error} \
        GITHUB_OUTPUT="$tmp/check-output" publish --check-published 2>&1) || status=$?
    if [[ $status != "$expected_exit" || $output != *"$expected_output"* ||
        $(<"$tmp/check-output") != "${expected_needed:+needed=$expected_needed}" ]]; then
        printf '%s failed (exit %s):\n%s\n' "$name" "$status" "$output" >&2
        exit 1
    fi
    echo "Passed: $name"
}

check_ref() {
    jq -cn --arg ref "$1" --arg sha "$2" --arg type "${3:-commit}" '[{ref: $ref, object: {sha: $sha, type: $type}}]'
}
check_release() {
    jq -cn --argjson draft "$1" --arg name "$2" --arg asset "${3:-releases.latest.json}" \
        '{isDraft: $draft, name: $name, assets: [{name: $asset}]}'
}
check_feed() {
    printf '{"Assets":[{"Type":"Full","PackageId":"sidenote","Version":"%s","FileName":"sidenote-%s-latest-full.nupkg"}]}\n' "$1" "$1"
}
older_sha=abcdef0123456789abcdef0123456789abcdef01
head_ref=$(check_ref refs/tags/latest-main "$RELEASE_SHA")
proved_release=$(check_release false "Sidenote latest $RELEASE_TAG")
proved_feed=$(check_feed "${RELEASE_TAG#v}")
run_check_case 'check: first Latest needs a build' 0 'latest-main does not exist yet' true '[]'
run_check_case 'check: a prefixed tag is not latest-main' 0 'latest-main does not exist yet' true \
    "$(check_ref refs/tags/latest-main-old "$RELEASE_SHA")"
run_check_case 'check: an older published commit needs a build' 0 "latest-main is at $older_sha" true \
    "$(check_ref refs/tags/latest-main "$older_sha")"
run_check_case 'check: the selected commit is already published' 0 "already publishes $RELEASE_SHA as $RELEASE_TAG" false \
    "$head_ref" "$proved_release" "$proved_feed"
run_check_case 'check: an annotated tag resolves to the published commit' 0 'already publishes' false \
    "$(check_ref refs/tags/latest-main 1111111111111111111111111111111111111111 tag)" "$proved_release" "$proved_feed" "$RELEASE_SHA"
run_check_case 'check: the same commit under an older identity is not rebuilt' 0 'as v0.1.0-dev.3.main.916' false \
    "$head_ref" "$(check_release false 'Sidenote latest v0.1.0-dev.3.main.916')" "$(check_feed 0.1.0-dev.3.main.916)"
run_check_case 'check: an interrupted publish of this identity is finished' 0 'was interrupted' true \
    "$head_ref" "$(check_release false 'Sidenote latest v0.1.1-dev.2.main.122')" "$proved_feed"
run_check_case 'check: a draft release at the selected commit fails closed' 1 'not a published Latest feed' '' \
    "$head_ref" "$(check_release true "Sidenote latest $RELEASE_TAG")" "$proved_feed"
run_check_case 'check: a release without a feed fails closed' 1 'not a published Latest feed' '' \
    "$head_ref" "$(check_release false "Sidenote latest $RELEASE_TAG" SHA256SUMS)" "$proved_feed"
run_check_case 'check: a missing release fails closed' 1 'not a published Latest feed' '' "$head_ref"
run_check_case 'check: an unreadable feed fails closed' 1 'Could not identify the published Latest package version' '' \
    "$head_ref" "$proved_release" '{"Assets":[]}'
run_check_case 'check: a tag lookup failure fails closed' 1 'Failed to look up the latest-main tag' '' error
run_check_case 'check: a malformed tag lookup fails closed' 1 'Failed to look up the latest-main tag' '' '{"ref":"refs/tags/latest-main"}'
run_check_case 'check: an unreadable annotated tag fails closed' 1 'Failed to dereference the latest-main tag' '' \
    "$(check_ref refs/tags/latest-main 1111111111111111111111111111111111111111 tag)"
RELEASE_INTENT= RELEASE_TAG=v0.1.0 run_check_case 'check: requires the frozen Latest intent' 1 'Expected manual Latest intent' '' '[]'
run_case 'published Dev version is higher despite a lower main number' 0 'older than published Latest' '' ahead exact ahead exists 0.1.1-dev.3.main.1
run_case 'published core version is higher despite a lower Dev number' 0 'older than published Latest' '' ahead exact ahead exists 0.1.2-dev.0.main.1
run_case 'higher version on the same commit skips' 0 'identical relative to latest-main' '' ahead exact identical complete
run_case 'lower version on the same commit skips' 0 'older than published Latest' '' ahead exact identical complete 0.1.1-dev.2.main.136
run_case 'identical interrupted draft fails closed' 1 'requires a published release and feed' '' ahead exact identical draft
run_case 'equal public package with stale tag finishes' 0 '--draft=false' PATCH,edit ahead exact ahead incomplete 0.1.1-dev.2.main.135
run_case 'identical tag without a feed fails closed' 1 'requires a published release and feed' '' ahead exact identical inventory-empty
run_case 'identical tag without a release fails closed' 1 'its release is missing' '' ahead exact identical missing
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
run_case 'identical tag with unreadable feed fails closed' 1 'Failed to download the published Latest feed' '' ahead exact identical complete error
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

saved_upload_writes() {
    local version=${1#v}
    printf 'upload sidenote-latest-Setup.exe.previous-%s\nupload SHA256SUMS.previous-%s\n' "$version" "$version"
}

saved_delete_writes() {
    local version=${1#v}
    printf 'delete-asset SHA256SUMS.previous-%s\ndelete-asset sidenote-latest-Setup.exe.previous-%s\n' "$version" "$version"
}

run_recovery_case() {
    local name=$1 candidate=$2 candidate_tag=$3 damage=$4
    local expected_exit=$5 expected_output=$6 expected_writes=$7
    local output status=0
    local remote="$tmp/remote-$damage" state="$tmp/recovery-state-$damage" log="$tmp/writes-$damage"
    local full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    local old_sha=abcdef0123456789abcdef0123456789abcdef01
    local candidate_sha=$RELEASE_SHA candidate_version=${candidate_tag#v}
    if [[ $candidate_tag != "$RELEASE_TAG" ]]; then
        candidate_sha=fedcba9876543210fedcba9876543210fedcba98
    fi
    local rolling_uploads=$'upload sidenote-latest-Setup.exe\nupload SHA256SUMS\nupload releases.latest.json'

    mkdir "$remote" "$state"
    cp -- "$tmp/older"/* "$remote/"
    printf '%s\n' "$old_sha" > "$state/tag-sha"
    printf 'Sidenote latest %s\n' "$older_tag" > "$state/title"
    seed_notes "$older_tag" "$old_sha" > "$state/notes"
    : > "$log"
    output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
        ASSET_DIR="$tmp/proved" REMOTE_ASSETS="$remote" REMOTE_STATE="$state" WRITE_LOG="$log" FAIL_FEED_UPLOAD=1 \
        publish 2>&1) || status=$?
    if [[ $status != 1 || $output != *'Simulated failed feed upload after deletion'* ||
        $(<"$log") != "$(saved_upload_writes "$older_tag")"$'\n'"upload $full"$'\n'"$rolling_uploads" ||
        -e $remote/releases.latest.json || ! -f $remote/$full ]]; then
        printf '%s did not reproduce the deleted feed (exit %s):\n%s\n' "$name" "$status" "$output" >&2
        exit 1
    fi

    case $damage in
        package) echo corrupted > "$remote/$full" ;;
        installer)
            echo corrupted > "$remote/sidenote-latest-Setup.exe"
            # A newer release title rules out resuming this candidate's shared upload.
            printf 'Sidenote latest %s\n' "$newer_tag" > "$state/title"
            ;;
        delta) echo corrupted > "$remote/sidenote-$candidate_version-latest-delta.nupkg" ;;
        checksum)
            : > "$log"
            status=0
            output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
                ASSET_DIR="$candidate" RELEASE_TAG="$candidate_tag" RELEASE_SHA="$candidate_sha" \
                REMOTE_ASSETS="$remote" REMOTE_STATE="$state" WRITE_LOG="$log" FAIL_CHECKSUM_UPLOAD=1 \
                publish 2>&1) || status=$?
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
        REMOTE_ASSETS="$remote" REMOTE_STATE="$state" WRITE_LOG="$log" \
        publish 2>&1) || status=$?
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

name=publish-succeeds-when-anonymous-api-reads-are-refused
remote="$tmp/anon-403-remote" state="$tmp/anon-403-state" log="$tmp/anon-403-writes"
mkdir "$remote" "$state"
cp -- "$tmp/older"/* "$remote/"
printf '%s\n' abcdef0123456789abcdef0123456789abcdef01 > "$state/tag-sha"
printf 'Sidenote latest %s\n' "$older_tag" > "$state/title"
seed_notes "$older_tag" abcdef0123456789abcdef0123456789abcdef01 > "$state/notes"
: > "$log"
status=0
output=$(MAIN_STATUS=ahead TAG_RESPONSE=exact LATEST_STATUS=ahead RELEASE_STATE=exists DRY_RUN=0 \
    ASSET_DIR="$tmp/proved" REMOTE_ASSETS="$remote" REMOTE_STATE="$state" WRITE_LOG="$log" \
    ANONYMOUS_API_READS_REFUSED=1 publish 2>&1) || status=$?
expected_writes="$(saved_upload_writes "$older_tag")"$'\n'"upload sidenote-${RELEASE_TAG#v}-latest-full.nupkg"$'\nupload sidenote-latest-Setup.exe\nupload SHA256SUMS\nupload releases.latest.json\nPATCH\nedit\n'"$(saved_delete_writes "$older_tag")"
if [[ $status != 0 || $output != *'Latest publish completed'* || $(<"$log") != "$expected_writes" ||
    $output == *'Public Latest read failed'* ]]; then
    printf '%s failed (exit %s):\n%s\n' "$name" "$status" "$output" >&2
    cat "$log" >&2
    exit 1
fi
cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
[[ $(<"$state/tag-sha") == "$RELEASE_SHA" && $(wc -l < "$state/release-page-reads") == 1 ]]
echo "Passed: $name"

newer_writes="$(printf '%s\n' 'upload sidenote-latest-Setup.exe' 'upload SHA256SUMS' \
    "upload sidenote-${newer_tag#v}-latest-delta.nupkg" "upload sidenote-${newer_tag#v}-latest-full.nupkg" \
    'upload releases.latest.json' PATCH edit)"$'\n'"$(saved_delete_writes "$older_tag")"
run_recovery_case 'same candidate repairs the deleted feed' "$tmp/proved" "$RELEASE_TAG" equal \
    0 'Rolling latest-main release branch: exists' $'upload releases.latest.json\nPATCH\nedit\n'"$(saved_delete_writes "$older_tag")"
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
        env "$@" bash -c publish 2>&1) || status=$?
    if [[ $status != "$expected_exit" || $output != *"$expected_output"* || $(<"$log") != "$expected_writes" ||
        ( ${expected_ref_headers+x} && $(grep -i '^x-' <<< "$output") != "$expected_ref_headers" ) ||
        ( $output == *'Previous Latest generation restored and verified.'* && $expected_output != *'Previous Latest generation restored and verified.'* ) ||
        $output == *fixture-*-canary* || ${output,,} == *authorization:* || ( $status != 0 && $output == *'Latest publish completed'* ) ]]; then
        printf '%s failed (exit %s):\n%s\n' "$name" "$status" "${output//fixture-*-canary/[redacted]}" >&2
        cat "$log" >&2
        exit 1
    fi
}

run_retention_case() {
    local name=$1 failure=$2
    local remote="$tmp/assets-$failure" state="$tmp/state-$failure" log="$tmp/write-log-$failure"
    local old_sha=abcdef0123456789abcdef0123456789abcdef01
    local old_title='Sidenote latest v0.1.1-dev.2.main.134' old_notes
    old_notes=$(seed_notes v0.1.1-dev.2.main.134 "$old_sha")
    local oldest=sidenote-0.1.1-dev.2.main.132-latest-full.nupkg pending=releases.latest.json.pending
    local full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    local feed_upload='upload releases.latest.json' finish=$'PATCH\nedit'
    local saved_uploads=$(saved_upload_writes v0.1.1-dev.2.main.134)
    local saved_deletes=$(saved_delete_writes v0.1.1-dev.2.main.134)
    local uploads="$saved_uploads"$'\n'"upload $full"$'\nupload sidenote-latest-Setup.exe\nupload SHA256SUMS\n'"$feed_upload"
    local delete_oldest="delete-asset $oldest" cleanup
    local -a retained
    cleanup="$delete_oldest"$'\n'"delete-asset $pending"$'\n'"$saved_deletes"

    mkdir "$remote" "$state"
    cp -- "$tmp/retained-134"/* "$tmp/retained-133"/*.nupkg "$tmp/retained-132"/*.nupkg "$remote/"
    touch "$remote/$pending"
    printf '%s\n' "$old_sha" > "$state/tag-sha"
    printf '%s\n' "$old_title" > "$state/title"
    printf '%s\n' "$old_notes" > "$state/notes"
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
        feed)
            run_retention_attempt 0 'Rolling latest-main release branch: exists' "$feed_upload"$'\n'"$finish"$'\n'"$cleanup"
            retained=("$remote"/*.nupkg)
            [[ ${#retained[@]} == 3 && ! -e $remote/$oldest && ! -e $remote/$pending ]]
            ;;
        delete)
            run_retention_attempt 0 'identical relative to latest-main' "$saved_deletes"
            retained=("$remote"/*.nupkg)
            [[ ${#retained[@]} == 4 && -f $remote/$oldest && -f $remote/$pending ]]
            ;;
        edit) run_retention_attempt 0 'Latest publish completed' $'edit\n'"$cleanup" ;;
    esac
    [[ -f $remote/$full &&
        -f $remote/sidenote-0.1.1-dev.2.main.133-latest-full.nupkg &&
        -f $remote/sidenote-0.1.1-dev.2.main.134-latest-full.nupkg ]]
    [[ $(<"$state/tag-sha") == "$RELEASE_SHA" && $(<"$state/title") == "Sidenote latest $RELEASE_TAG" ]]
    cmp -- "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" "$state/notes"
    cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
    if [[ $failure == edit ]]; then
        run_retention_attempt 0 'Latest publish completed' \
            "$(saved_upload_writes "$RELEASE_TAG")"$'\n'"upload sidenote-${newer_tag#v}-latest-delta.nupkg"$'\n'"upload sidenote-${newer_tag#v}-latest-full.nupkg"$'\nupload sidenote-latest-Setup.exe\nupload SHA256SUMS\n'"$feed_upload"$'\n'"$finish"$'\ndelete-asset sidenote-0.1.1-dev.2.main.133-latest-full.nupkg'$'\n'"$(saved_delete_writes "$RELEASE_TAG")" \
            ASSET_DIR="$tmp/newer" RELEASE_TAG="$newer_tag" RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98
    fi
    echo "Passed: $name"
}

for build in 132 133 134; do
    prepare_artifact "$tmp/retained-$build" "v0.1.1-dev.2.main.$build"
done
run_retention_case 'same-version feed repair restores three retained builds' feed
run_retention_case 'same commit leaves failed asset cleanup alone' delete
run_retention_case 'same commit repairs interrupted metadata and unblocks the next publish' edit

run_completed_retention_case() {
    local name=$1 failure=$2
    local remote="$tmp/assets-$failure" state="$tmp/state-$failure" log="$tmp/write-log-$failure"
    local prefix=sidenote-0.1.1-dev.2.main full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    local build candidate_tag candidate_dir later_full delta expected_sha=$RELEASE_SHA
    local -a expected_assets=(SHA256SUMS releases.latest.json sidenote-latest-Setup.exe "$full")
    mkdir "$remote" "$state"
    cp -- "$tmp/retained-134"/* "$tmp/retained-133"/*.nupkg "$remote/"
    echo abcdef0123456789abcdef0123456789abcdef01 > "$state/tag-sha"
    echo 'Sidenote latest v0.1.1-dev.2.main.134' > "$state/title"
    seed_notes v0.1.1-dev.2.main.134 "$(<"$state/tag-sha")" > "$state/notes"
    run_retention_attempt 0 'Rolling latest-main release branch: exists' \
        "$(saved_upload_writes v0.1.1-dev.2.main.134)"$'\n'"upload $full"$'\nupload sidenote-latest-Setup.exe\nupload SHA256SUMS\nupload releases.latest.json\nPATCH\nedit\n'"$(saved_delete_writes v0.1.1-dev.2.main.134)"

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
                    "$(saved_upload_writes "$RELEASE_TAG")"$'\n'"${delta}upload $later_full"$'\nupload sidenote-latest-Setup.exe' \
                    ASSET_DIR="$candidate_dir" RELEASE_TAG="$candidate_tag" \
                    RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98 FAIL_UPLOAD_NAME=sidenote-latest-Setup.exe
            done
            run_retention_attempt 0 'identical relative to latest-main' "$(saved_delete_writes "$RELEASE_TAG")"
            expected_assets+=("$prefix."{133,134,136,137,138}-latest-full.nupkg "$prefix.137-latest-delta.nupkg")
            ;;
        orphan-delta)
            later_full="$prefix.136-latest-full.nupkg"
            delta="$prefix.136-latest-delta.nupkg"
            run_retention_attempt 1 "Simulated failed upload of $later_full" "$(saved_upload_writes "$RELEASE_TAG")"$'\n'"upload $delta"$'\n'"upload $later_full" \
                ASSET_DIR="$tmp/newer" RELEASE_TAG="$newer_tag" \
                RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98 FAIL_UPLOAD_NAME="$later_full"
            run_retention_attempt 0 'identical relative to latest-main' "$(saved_delete_writes "$RELEASE_TAG")"
            expected_assets+=("$prefix."{133,134}-latest-full.nupkg "$delta")
            ;;
        sort)
            expected_sha=abcdef0123456789abcdef0123456789abcdef01
            printf '%s\n' "$expected_sha" > "$state/tag-sha"
            cp -- "$tmp/retained-132"/*.nupkg "$remote/"
            touch "$remote/releases.latest.json.pending"
            run_retention_attempt 1 'Simulated failed retention sort' '' FAIL_RETENTION_SORT=1
            expected_assets+=("$prefix."{132,133,134}-latest-full.nupkg releases.latest.json.pending)
            ;;
    esac

    diff -u <(printf '%s\n' "${expected_assets[@]}" | LC_ALL=C sort) \
        <(cd "$remote" && printf '%s\n' * | LC_ALL=C sort)
    [[ $(<"$state/tag-sha") == "$expected_sha" && $(<"$state/title") == "Sidenote latest $RELEASE_TAG" ]]
    cmp -- "$RUNNER_TEMP/sidenote-$RELEASE_TAG-notes.md" "$state/notes"
    cmp -- "$tmp/proved/releases.latest.json" "$remote/releases.latest.json"
    echo "Passed: $name"
}

run_completed_retention_case 'completed release keeps its full package after later publishes fail' later-fulls
run_completed_retention_case 'same commit leaves an orphan delta alone' orphan-delta
run_completed_retention_case 'retention sort failure stops before release writes' sort

seed_readback_case() {
    local slug=${name//[\/:]/-}
    remote="$tmp/readback-$slug" state="$tmp/state-$slug" log="$tmp/log-$slug"
    mkdir -- "$remote" "$state"
    cp -- "$tmp/retained-134"/* "$tmp/retained-"{132,133}/*.nupkg "$remote/"
    : > "$remote/releases.latest.json.pending"
    echo "$old_sha" > "$state/tag-sha"
    echo 'Sidenote latest v0.1.1-dev.2.main.134' > "$state/title"
    seed_notes v0.1.1-dev.2.main.134 "$old_sha" > "$state/notes"
}

matches_generation() {
    local dir=$1 version=$2 target=$3 asset feed_version=${2#v}
    [[ $(<"$state/tag-sha") == "$target" && $(<"$state/title") == "Sidenote latest $version" ]] || return 1
    cmp -s -- "$state/notes" <(seed_notes "$version" "$target") || return 1
    for asset in "$dir"/*; do cmp -s -- "$asset" "$remote/${asset##*/}" || return 1; done
    (cd "$remote" && sha256sum --strict --status -c SHA256SUMS) || return 1
    jq -e --arg version "$feed_version" '
        type == "object" and (.Assets |
            type == "array" and length > 0 and all(.[];
                .PackageId == "sidenote" and .Version == $version and
                .FileName == ("sidenote-" + .Version + "-latest-" + (.Type | ascii_downcase) + ".nupkg")))
    ' "$remote/releases.latest.json" >/dev/null || return 1
}

read_public_asset() {
    GH_TOKEN= GITHUB_TOKEN= GH_ENTERPRISE_TOKEN= GITHUB_ENTERPRISE_TOKEN= REMOTE_ASSETS="$remote" REMOTE_STATE="$state" \
        curl --disable "https://github.com/fixture/sidenote/releases/download/latest-main/$1" 2>/dev/null
}

assert_public_assets() {
    local asset
    for asset in "$1"/*; do read_public_asset "${asset##*/}" | cmp -- - "$asset" || return 1; done
}

assert_public_generation() {
    matches_generation "$@" && assert_public_assets "$1"
}

baseline_refusal_cases() {
    local name mode before start
    local previous="$tmp/retained-134" old_version=v0.1.1-dev.2.main.134
    for mode in unavailable missing stale nul identity snapshot-timeout; do
        name="baseline-refuses-before-writes/$mode"
        seed_readback_case
        local -a fault=()
        case $mode in
            unavailable) fault=(SNAPSHOT_DOWNLOAD_FAIL=1) ;;
            missing) rm -- "$remote/$setup" ;;
            stale)
                fault=(SNAPSHOT_CACHE="$previous")
                echo 'different Setup bytes in the authenticated inventory' > "$remote/$setup"
                (cd "$remote" && sha256sum -- "$setup" "$feed" "sidenote-${old_version#v}-latest-full.nupkg") > "$remote/$sums"
                ;;
            nul) sed -i '1s/  /\x00  /' "$remote/$sums" ;;
            identity) fault=(SNAPSHOT_ID_CHANGE=1) ;;
            snapshot-timeout) fault=(SNAPSHOT_HANG=1) ;;
        esac
        before=$(RELEASE_STATE=exists asset_inventory "$remote"/*)
        start=$SECONDS
        run_retention_attempt 1 "$baseline_error" '' ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 "${fault[@]}"
        [[ $(RELEASE_STATE=exists asset_inventory "$remote"/*) == "$before" && $(<"$state/tag-sha") == "$old_sha" &&
            $(<"$state/title") == "Sidenote latest $old_version" ]]
        cmp -- "$state/notes" <(seed_notes "$old_version" "$old_sha")
        if [[ $mode == unavailable ]]; then [[ -f $state/snapshot-download-failed ]]; fi
        if [[ $mode == snapshot-timeout ]]; then [[ -f $state/snapshot-hung && $((SECONDS-start)) -lt 15 ]]; fi
        if [[ $mode == @(unavailable|identity|snapshot-timeout) ]]; then assert_public_generation "$previous" "$old_version" "$old_sha"; fi
        echo "Passed: $name"
        if [[ $mode == @(unavailable|snapshot-timeout) ]]; then
            name="baseline-retry-after-$mode"
            run_retention_attempt 0 "Verified public Latest feed, Setup, checksums, packages, tag and notes for $RELEASE_TAG ($RELEASE_SHA)." \
                "$writes"$'\nPATCH\nedit'"$cleanup" ASSET_DIR="$candidate"
            assert_public_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
            echo "Passed: $name"
        fi
    done
}

baseline_advance_cases() {
    local name mode served expected_ref before
    local -a advance
    for mode in split missing-ref; do
        name="baseline-refuses-newer-advance/$mode"
        seed_readback_case
        assert_public_generation "$previous" "$old_version" "$old_sha"
        if [[ $mode == split ]]; then
            run_retention_attempt 1 'Previous Latest generation could not be restored and verified.' "$writes"$'\nPATCH' \
                ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 REFUSAL_CHANGE=transport GH_TOKEN=fixture-redaction-canary
            served=$candidate expected_ref=$old_sha
            advance=(ASSET_DIR="$tmp/newer" RELEASE_TAG="$newer_tag" RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98)
        else
            : > "$state/tag-sha"
            served=$previous expected_ref=
            advance=(ASSET_DIR="$candidate" TAG_RESPONSE=absent)
        fi
        assert_public_assets "$served"
        before=$(RELEASE_STATE=exists asset_inventory "$remote"/*)
        run_retention_attempt 1 "$baseline_error" '' "${advance[@]}"
        [[ $(RELEASE_STATE=exists asset_inventory "$remote"/*) == "$before" && $(<"$state/tag-sha") == "$expected_ref" &&
            $(<"$state/title") == "Sidenote latest $old_version" ]]
        cmp -- "$state/notes" <(seed_notes "$old_version" "$old_sha")
        assert_public_assets "$served"
        echo "Passed: $name"
    done
}

assert_asset_id_reads() {
    local asset name id
    local -a package=("$1"/*-latest-full.nupkg)
    # Only the uniquely named package may be read through its public download link.
    [[ $(<"$state/asset-alias-reads") == "${package[0]##*/}" && -s $state/asset-id-reads ]]
    for asset in "$1"/*; do
        name=${asset##*/}
        id=$(stat -c %i -- "$remote/$name")
        printf '%s %s\n' "$id" "$name"
    done | sort | cmp -- - <(sort "$state/asset-id-reads")
}

restore_cases() {
    local name mode asset operation expected boundary previous="$tmp/retained-134" repair
    local refused="$writes"$'\nPATCH' attempted
    local -a refusal=(FAIL_REF_UPDATE=1 GH_TOKEN=fixture-redaction-canary ANNOTATED_REF=1)
    name=ref-update-403-restores-previous
    seed_readback_case
    run_retention_attempt 1 'Previous Latest generation restored and verified.' "$refused"$'\n'"$retry" \
        ASSET_DIR="$candidate" "${refusal[@]}"
    assert_public_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha"
    echo "Passed: $name"

    name=restore-public-readback-ignores-stale-alias
    seed_readback_case
    run_retention_attempt 1 'Previous Latest generation restored and verified.' "$refused"$'\n'"$retry" \
        ASSET_DIR="$candidate" "${refusal[@]}" STALE_ALIAS_MANIFEST="$candidate/$sums"
    matches_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha"
    assert_asset_id_reads "$previous"
    echo "Passed: $name"

    name=restore-public-readback-observes-once
    seed_readback_case
    expected=$'Public Latest restore observation failed at SHA256SUMS contents.\n'\
'Previous Latest generation could not be restored and verified.'
    run_retention_attempt 1 "$expected" "$refused"$'\n'"$retry" \
        ASSET_DIR="$candidate" "${refusal[@]}" REFUSAL_CHANGE=restore-read
    [[ $(<"$state/restore-manifest-reads") == SHA256SUMS ]]
    matches_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha"
    echo "Passed: $name"

    name=restore-public-release-page-failed
    seed_readback_case
    expected=$'Public Latest restore observation failed at public release page.\n'\
'Previous Latest generation could not be restored and verified.'
    run_retention_attempt 1 "$expected" "$refused"$'\n'"$retry" \
        ASSET_DIR="$candidate" "${refusal[@]}" RELEASE_PAGE_FAULT=1
    [[ $(wc -l < "$state/release-page-reads") == 1 ]]
    matches_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha"
    echo "Passed: $name"

    for mode in ref release package transport restore-next restore-read uncertain conflict message no-status; do
        local -a fault=()
        case $mode in
            ref) name=ref-changed-before-restore; fault=(REFUSAL_CHANGE=ref) ;;
            release) name=release-changed-before-restore; fault=(REFUSAL_CHANGE=release) ;;
            package) name=package-changed-before-restore; fault=(REFUSAL_CHANGE=package) ;;
            transport) name=restore-guard-transport-failure; fault=(REFUSAL_CHANGE=transport) ;;
            restore-next) name=release-changed-between-restore-writes; fault=(REFUSAL_CHANGE=restore-next) ;;
            restore-read) name=restore-public-readback-failed; fault=(REFUSAL_CHANGE=restore-read) ;;
            uncertain) name=uncertain-ref-update-does-not-restore; fault=(REFUSAL_HTTP=500) ;;
            conflict|message|no-status) name="refusal-authority/$mode"; fault=(REFUSAL_CHANGE="$mode") ;;
        esac
        seed_readback_case
        expected='Previous Latest generation could not be restored and verified.'
        attempted=$refused
        case $mode in
            uncertain) expected='(HTTP 500)' ;;
            conflict|message) expected='Update Latest tag ref failed.' ;;
            no-status) expected='gh: transport failed' ;;
            restore-next) attempted+=$'\n'"upload $setup" ;;
            restore-read)
                attempted+=$'\n'"$retry"
                expected=$'Public Latest restore observation failed at SHA256SUMS contents.\n'"$expected"
                ;;
        esac
        run_retention_attempt 1 "$expected" "$attempted" ASSET_DIR="$candidate" "${refusal[@]}" "${fault[@]}"
        case $mode in
            restore-read) matches_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha" ;;
            restore-next)
                read_public_asset "$setup" | cmp -- - "$previous/$setup"
                read_public_asset "$feed" | cmp -- - "$candidate/$feed"
                ;;
            *) read_public_asset "$setup" | cmp -- - "$candidate/$setup" ;;
        esac
        [[ $(<"$state/tag-sha") == "$old_sha" && -f $remote/$oldest && -f $remote/$pending ]]
        echo "Passed: $name"
    done

    for mode in Authorization Proxy-Authorization; do
        name="restore-header-redaction/$mode"
        seed_readback_case
        expected="Restore previous Latest $setup failed."$'\n[redacted header]'
        local suffix=
        if [[ $mode == Authorization ]]; then suffix=' (HTTP 422)'; fi
        run_retention_attempt 1 "$expected$suffix" "$refused"$'\n'"upload $setup" \
            ASSET_DIR="$candidate" "${refusal[@]}" RESTORE_HEADER="$mode" RESTORE_HEADER_STATUS="$suffix"
        [[ ! -e $remote/$setup && -f $remote/$oldest && -f $remote/$pending ]]
        if [[ $mode == Authorization ]]; then
            run_retention_attempt 1 'Simulated failed checksum upload' "${retry%$'\n'*}" ASSET_DIR="$candidate" FAIL_CHECKSUM_UPLOAD=1
            [[ -f $remote/$oldest && -f $remote/$pending ]]
        fi
        run_retention_attempt 0 'Latest publish completed' "${retry%$'\n'*}"$'\nPATCH\nedit'"$cleanup" ASSET_DIR="$candidate"
        matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
        echo "Passed: $name"
    done

    attempted=$refused
    for asset in "$setup" "$sums" "$feed"; do
        attempted+=$'\n'"upload $asset"
        for operation in clobber upload; do
            boundary="$operation:$asset"
            name="death-after-each-restore-write:$boundary"
            seed_readback_case
            run_retention_attempt 137 'Update Latest tag ref failed.' "$attempted" \
                ASSET_DIR="$candidate" "${refusal[@]}" DEATH_AT="restore-$boundary"
            if [[ $operation == clobber ]]; then
                if read_public_asset "$asset" >/dev/null; then
                    echo "$name left the deleted asset available." >&2; return 1
                fi
            else
                read_public_asset "$asset" | cmp -- - "$previous/$asset"
            fi
            if [[ $boundary == "upload:$feed" ]]; then
                matches_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha"
            elif matches_generation "$previous" v0.1.1-dev.2.main.134 "$old_sha"; then
                echo "$name recorded a complete generation too early." >&2; return 1
            fi
            [[ $(<"$state/tag-sha") == "$old_sha" && -f $remote/$oldest && -f $remote/$pending ]]
            echo "Passed: $name"
            repair=${retry%$'\n'*}
            if [[ $asset == "$feed" ]]; then repair=$retry; fi
            if [[ $boundary == "upload:$feed" ]]; then repair=$shared_resume_writes; fi
            run_retention_attempt 0 'Latest publish completed' "$repair"$'\nPATCH\nedit'"$cleanup" ASSET_DIR="$candidate"
            matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
            for file in "$candidate"/*; do read_public_asset "${file##*/}" | cmp -- - "$file"; done
            echo "Passed: forward-repair-after-restore:$boundary"
        done
    done

    name=forward-repair-after-restore/newer
    seed_readback_case
    run_retention_attempt 137 'Update Latest tag ref failed.' "$attempted" \
        ASSET_DIR="$candidate" "${refusal[@]}" DEATH_AT="restore-clobber:$feed"
    rm -- "$remote/$oldest" "$remote/sidenote-0.1.1-dev.2.main.133-latest-full.nupkg" "$remote/$pending"
    local newer_restore_writes
    newer_restore_writes="$(printf '%s\n' "upload $setup" "upload $sums" \
        "upload sidenote-${newer_tag#v}-latest-delta.nupkg" "upload sidenote-${newer_tag#v}-latest-full.nupkg" \
        "upload $feed" PATCH edit)"$'\n'"$(saved_delete_writes "$old_version")"
    run_retention_attempt 0 'Latest publish completed' "$newer_restore_writes" ASSET_DIR="$tmp/newer" \
        RELEASE_TAG="$newer_tag" RELEASE_SHA=fedcba9876543210fedcba9876543210fedcba98
    matches_generation "$tmp/newer" "$newer_tag" fedcba9876543210fedcba9876543210fedcba98
    echo "Passed: $name"
}

readback_cases() {
    local name=ref-update-403-diagnostics old_sha=abcdef0123456789abcdef0123456789abcdef01
    local remote state log candidate="$tmp/readback-candidate" observed= boundary generation operation fault failure retry cleanup
    local previous="$tmp/retained-134" old_version=v0.1.1-dev.2.main.134
    local baseline_error='Could not verify the previous Latest rollback baseline; refusing to publish.'
    local full="sidenote-${RELEASE_TAG#v}-latest-full.nupkg" delta="sidenote-${RELEASE_TAG#v}-latest-delta.nupkg"
    local setup=sidenote-latest-Setup.exe sums=SHA256SUMS feed=releases.latest.json
    local oldest=sidenote-0.1.1-dev.2.main.132-latest-full.nupkg pending=releases.latest.json.pending writes
    local saved_setup_copy="sidenote-latest-Setup.exe.previous-${old_version#v}"
    local saved_sums_copy="SHA256SUMS.previous-${old_version#v}"
    prepare_artifact "$candidate" "$RELEASE_TAG" delta
    writes="$(saved_upload_writes "$old_version")"$'\n'$(printf 'upload %s\n' "$delta" "$full" "$setup" "$sums" "$feed")
    cleanup=$'\n'"delete-asset $oldest"$'\n'"delete-asset $pending"$'\n'"$(saved_delete_writes "$old_version")"
    retry=$(printf 'upload %s\n' "$setup" "$sums" "$feed")
    local shared_resume_writes="$(saved_upload_writes "$old_version")"$'\n'$(printf 'upload %s\n' "$setup" "$sums" "$feed")
    local restore_resume_writes="upload $setup"$'\n'"upload $sums"$'\n'"$shared_resume_writes"
    local delta_resume_writes="$(saved_upload_writes "$old_version")"$'\n'$(printf 'upload %s\n' "$full" "$setup" "$sums" "$feed")
    local refused_and_restored="$writes"$'\nPATCH\n'"$retry"
    seed_readback_case
    run_retention_attempt 1 \
        $'Update Latest tag ref failed.\ngh: Resource not accessible by integration [redacted] (HTTP 403)\nPrevious Latest generation restored and verified.' \
        "$refused_and_restored" \
        ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 GH_TOKEN=fixture-redaction-canary
    [[ $(<"$state/tag-sha") == "$old_sha" && -f $remote/$oldest ]]
    assert_public_generation "$previous" "$old_version" "$old_sha"
    echo "Passed: $name"

    (
        local expected_ref_headers headers
        export GH_TOKEN=fixture-redaction-canary
        name=ref-update-403-allowlisted-headers
        seed_readback_case
        expected_ref_headers=$'X-GitHub-Request-Id: D6F1:517AA:1EEA9:30DFE:67ABC234\n'\
$'X-Accepted-GitHub-Permissions: contents=write; contents=write, workflows=write'
        headers=$'x-github-request-id: D6F1:517AA:1EEA9:30DFE:67ABC234\r\n'\
$'x-accepted-github-permissions: contents=write; contents=write, workflows=write\r\n'
        local restored='Previous Latest generation restored and verified.'
        run_retention_attempt 1 $'(HTTP 403)\n'"$expected_ref_headers"$'\n'"$restored" "$refused_and_restored" \
            ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 REFUSAL_HEADERS="$headers"
        assert_public_generation "$previous" "$old_version" "$old_sha"
        echo "Passed: $name"
        name=ref-update-403-malformed-headers
        seed_readback_case
        expected_ref_headers=
        headers=$'X-GitHub-Request-Id: AB:ZZ\r\nX-Accepted-GitHub-Permissions: contents=owner\r\n'
        run_retention_attempt 1 $'(HTTP 403)\n'"$restored" "$refused_and_restored" \
            ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 REFUSAL_HEADERS="$headers"
        assert_public_generation "$previous" "$old_version" "$old_sha"
        echo "Passed: $name"

        local mode token request_id_header='X-GitHub-Request-Id: AB:CD'
        local permissions_header='X-Accepted-GitHub-Permissions: contents=write' crlf=$'\r\n'
        for mode in repeated-request-id repeated-permissions body-boundary overlength token-in-header colonless folded \
                space-before-colon tab-before-colon; do
            name="ref-update-403-$mode"
            seed_readback_case
            headers=
            expected_ref_headers=
            token=$GH_TOKEN
            case $mode in
                repeated-request-id)
                    headers="$request_id_header$crlf"$'x-github-request-id: EF:01\r\n'"$permissions_header$crlf"
                    expected_ref_headers=$permissions_header
                    ;;
                repeated-permissions)
                    headers="$permissions_header$crlf"$'x-accepted-github-permissions: actions=read\r\n'"$request_id_header$crlf"
                    expected_ref_headers=$request_id_header
                    ;;
                body-boundary)
                    headers="$request_id_header$crlf"
                    expected_ref_headers=$request_id_header
                    ;;
                overlength)
                    printf -v headers 'X-GitHub-Request-Id: %079d:A\r\nX-Accepted-GitHub-Permissions: p%0251d=read\r\n' 0 0
                    ;;
                token-in-header)
                    token=AB:CD
                    headers=$'X-GitHub-Request-Id: 12:AB:CD:34\r\n'
                    ;;
                colonless) headers="$permissions_header$crlf"$'malformed-field\r\n'"$request_id_header$crlf" ;;
                folded) headers="$permissions_header$crlf"$'\tcontinuation: value\r\n'"$request_id_header$crlf" ;;
                space-before-colon) headers=$'X-GitHub-Request-Id : 3C:4D\r\n'"$request_id_header$crlf" ;;
                tab-before-colon) headers=$'X-GitHub-Request-Id\t: 3C:4D\r\n'"$request_id_header$crlf" ;;
            esac
            run_retention_attempt 1 $'(HTTP 403)\n'"${expected_ref_headers:+$expected_ref_headers$'\n'}$restored" "$refused_and_restored" ASSET_DIR="$candidate" \
                FAIL_REF_UPDATE=1 GH_TOKEN="$token" REFUSAL_HEADERS="$headers"
            assert_public_generation "$previous" "$old_version" "$old_sha"
            echo "Passed: $name"
        done
    )

    name=retry-after-checksum-failure
    seed_readback_case
    run_retention_attempt 1 'Simulated failed checksum upload after deletion' \
        "${writes%$'\n'*}" ASSET_DIR="$candidate" FAIL_CHECKSUM_UPLOAD=1
    read_public_asset "$setup" | cmp -s -- - "$candidate/$setup"
    read_public_asset "$feed" | cmp -s -- - "$tmp/retained-134/$feed"
    if read_public_asset "$sums" >/dev/null; then
        echo "$name left the checksum available." >&2; return 1
    fi
    [[ ! -e $remote/$sums && $(<"$state/tag-sha") == "$old_sha" ]]
    read_public_asset "$setup" | cmp -- - "$candidate/$setup"
    read_public_asset "$feed" | cmp -- - "$previous/$feed"
    run_retention_attempt 0 'Latest publish completed' "$restore_resume_writes"$'\nPATCH\nedit'"$cleanup" ASSET_DIR="$candidate"
    matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
    echo "Passed: $name"

    name=public-readback-ignores-stale-alias
    seed_readback_case
    run_retention_attempt 0 'Latest publish completed' "$writes"$'\nPATCH\nedit'"$cleanup" \
        ASSET_DIR="$candidate" STALE_ALIAS_MANIFEST="$tmp/retained-134/$sums"
    matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
    assert_asset_id_reads "$candidate"
    echo "Passed: $name"

    name=public-readback-delayed-visibility
    seed_readback_case
    run_retention_attempt 0 $'Public Latest observation 1/4 failed at release metadata.\n'\
"Verified public Latest feed, Setup, checksums, packages, tag and notes for $RELEASE_TAG ($RELEASE_SHA)." \
        "$writes"$'\nPATCH\nedit'"$cleanup" \
        ASSET_DIR="$candidate" READBACK_FAULT=delayed STALE_ALIAS_MANIFEST="$previous/$sums"
    [[ $(<"$state/readback-pauses") == 5 ]]
    assert_asset_id_reads "$candidate"
    assert_public_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
    echo "Passed: $name"

    name=public-readback-requires-public-release-page
    seed_readback_case
    run_retention_attempt 1 $'Public Latest observation 4/4 failed at public release page.\n'\
'Public Latest readback failed for the proved generation at public release page.' "$writes"$'\nPATCH\nedit' \
        ASSET_DIR="$candidate" RELEASE_PAGE_FAULT=1
    [[ $(wc -l < "$state/release-page-reads") == 4 && $(<"$state/readback-pauses") == $'5\n5\n5' ]]
    echo "Passed: $name"

    name=public-read-failure-names-status-and-limits
    seed_readback_case
    run_retention_attempt 1 \
        'Public Latest read failed for latest-main: curl exit 22, HTTP 403, x-ratelimit-limit: 60, x-ratelimit-remaining: 0.' \
        "$writes"$'\nPATCH\nedit' ASSET_DIR="$candidate" RELEASE_PAGE_FAULT=1
    echo "Passed: $name"

    local access package="sidenote-${RELEASE_TAG#v}-latest-full.nupkg"
    for access in refused altered; do
        name="public-readback-requires-public-download/$access"
        seed_readback_case
        run_retention_attempt 1 "Public Latest readback failed for the proved generation at public download $package." \
            "$writes"$'\nPATCH\nedit' ASSET_DIR="$candidate" PUBLIC_DOWNLOAD_FAULT="$access"
        echo "Passed: $name"
    done

    name=public-readback-attempt-cap
    seed_readback_case
    run_retention_attempt 1 $'Public Latest observation 4/4 failed at release metadata, notes, tag ref.\n'\
'Public Latest readback failed for the proved generation at release metadata, notes, tag ref.' "$writes"$'\nPATCH\nedit' \
        ASSET_DIR="$candidate" READBACK_FAULT=identity-drift
    [[ $(<"$state/readback-pauses") == $'5\n5\n5' ]]
    echo "Passed: $name"

    name=public-readback-predicates-must-match-together
    seed_readback_case
    run_retention_attempt 1 $'Public Latest observation 4/4 failed at notes.\n'\
'Public Latest readback failed for the proved generation at notes.' "$writes"$'\nPATCH\nedit' \
        ASSET_DIR="$candidate" READBACK_FAULT=changing
    [[ -f $state/readback-setup-mismatch && $(<"$state/readback-pauses") == $'5\n5\n5' ]]
    [[ -f $remote/$oldest && -f $remote/$pending ]]
    echo "Passed: $name"

    name=public-readback-deadline
    seed_readback_case
    run_retention_attempt 1 $'Public Latest readback deadline reached.\n'\
'Public Latest readback failed for the proved generation at notes.' "$writes"$'\nPATCH\nedit' \
        ASSET_DIR="$candidate" READBACK_FAULT=deadline
    [[ $(<"$state/readback-timeout") == '-k 1s 60s' ]]
    [[ -f $state/readback-tag-stalled && ! -e $state/readback-pauses ]]
    echo "Passed: $name"

    for fault in "$feed" "$setup" "$sums" "$full" "$delta" tag notes title stale download \
            inventory-id inventory-stale asset-replaced metadata-transport foreign-name wrong-checksum "unknown-id:$setup" "unknown-id:$sums"; do
        name="public-readback-detects-mismatch:$fault"
        seed_readback_case
        case $fault in
            tag) failure='tag ref' ;;
            notes) failure=notes ;;
            title) failure='release metadata' ;;
            "$sums") failure='SHA256SUMS contents' ;;
            stale) failure="asset digest $feed" ;;
            download) failure="asset download $setup" ;;
            inventory-id) failure='asset inventory' ;;
            inventory-stale) failure="asset digest $setup" ;;
            asset-replaced) failure='final asset inventory' ;;
            metadata-transport) failure='final release metadata' ;;
            foreign-name) failure='SHA256SUMS contents' ;;
            wrong-checksum) failure="asset digest $setup" ;;
            unknown-id:*) failure="asset download ${fault#*:}" ;;
            *) failure="asset digest $fault" ;;
        esac
        run_retention_attempt 1 "Public Latest readback failed for the proved generation at $failure." \
            "$writes"$'\nPATCH\nedit' ASSET_DIR="$candidate" \
            READBACK_FAULT="$fault" STALE_FEED="$tmp/retained-134/releases.latest.json"
        [[ -f $remote/$oldest && -f $remote/$pending ]]
        if [[ $fault == unknown-id:* ]]; then [[ -f $state/unknown-id-request && ! -e $state/asset-alias-reads ]]; fi
        echo "Passed: $name"
    done

    # The alternate downloads agree with each other while the API inventory describes the proved files.
    local public_overlay="$tmp/public-asset-overlay"
    mkdir -- "$public_overlay"
    cp -- "$candidate/"{"$feed","$setup","$full","$delta"} "$public_overlay/"
    printf 'different Setup bytes\n' >> "$public_overlay/$setup"
    (cd "$public_overlay" && sha256sum -- "$feed" "$setup" "$full" "$delta" > "$sums")

    for fault in proved-file tag-name draft-flag prerelease-flag duplicate-asset annotated-ref-replaced setup-transport; do
        name="public-readback-detects-mismatch:$fault"
        seed_readback_case
        case $fault in
            proved-file) failure="asset digest $sums, asset digest $setup" ;;
            tag-name|draft-flag|prerelease-flag) failure='release metadata' ;;
            duplicate-asset) failure='asset inventory' ;;
            annotated-ref-replaced) failure='final tag ref' ;;
            setup-transport) failure="asset download $setup" ;;
        esac
        run_retention_attempt 1 "Public Latest readback failed for the proved generation at $failure." \
            "$writes"$'\nPATCH\nedit' ASSET_DIR="$candidate" READBACK_FAULT="$fault" \
            PUBLIC_ASSET_OVERLAY="$public_overlay" ANNOTATED_REF=1
        [[ -f $remote/$oldest && -f $remote/$pending ]]
        echo "Passed: $name"
    done

    name=complete-and-retry
    seed_readback_case
    run_retention_attempt 0 'Latest publish completed' \
        "$writes"$'\nPATCH\nedit'"$cleanup" ASSET_DIR="$candidate" ANNOTATED_REF=1
    run_retention_attempt 1 'at final release metadata.' '' ASSET_DIR="$candidate" READBACK_FAULT=metadata-transport
    echo "Passed: $name"

    while IFS='|' read -r boundary generation operation; do
        name="death-after-each-write:$boundary"
        seed_readback_case
        local tag_response=exact
        if [[ $boundary == ref-post ]]; then
            # This path creates a missing ref while repairing a missing feed.
            rm -- "$remote/$feed"
            observed=$(printf 'upload %s\n' "$setup" "$sums" "$delta" "$full" "$feed")
            tag_response=absent
            : > "$state/tag-sha"
        fi
        if [[ -n $operation ]]; then observed="${observed:+$observed$'\n'}$operation"; fi
        run_retention_attempt 137 'Rolling latest-main release branch: exists' "$observed" \
            ASSET_DIR="$candidate" DEATH_AT="$boundary" TAG_RESPONSE="$tag_response"
        case $boundary in
            clobber:*|delete:*) if read_public_asset "${boundary#*:}" >/dev/null; then
                echo "$name left the removed asset available." >&2; return 1
            fi ;;
            upload:*)
                local upload_source="$candidate/${boundary#*:}"
                case $boundary in
                    "upload:$saved_setup_copy") upload_source="$previous/$setup" ;;
                    "upload:$saved_sums_copy") upload_source="$previous/$sums" ;;
                esac
                read_public_asset "${boundary#*:}" | cmp -- - "$upload_source" ;;
            ref|ref-post)
                [[ $(<"$state/tag-sha") == "$RELEASE_SHA" ]]
                assert_public_assets "$candidate"
                ;;
        esac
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
        local resume_writes= resume_output='Latest publish completed' resume_finish=$'PATCH\nedit'
        case $boundary in
            "upload:$saved_setup_copy"|"upload:$saved_sums_copy") resume_writes=$writes ;;
            "upload:$delta") resume_writes=$delta_resume_writes ;;
            "upload:$full") resume_writes=$shared_resume_writes ;;
            "clobber:$setup"|"upload:$setup"|"clobber:$sums"|"upload:$sums") resume_writes=$restore_resume_writes ;;
            "clobber:$feed") resume_writes="upload $feed" ;;
            "upload:$feed") resume_writes= ;;
            ref) resume_finish=$'edit' ;;
            metadata|delete:*) resume_finish= resume_output='identical relative to latest-main' ;;
            *) continue ;;
        esac
        local resume_expected
        if [[ -z $resume_finish ]]; then
            resume_expected=$(saved_delete_writes "$old_version")
        elif [[ -n $resume_writes ]]; then
            resume_expected="$resume_writes"$'\n'"$resume_finish""$cleanup"
        else
            resume_expected="$resume_finish""$cleanup"
        fi
        run_retention_attempt 0 "$resume_output" "$resume_expected" ASSET_DIR="$candidate"
        matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
        echo "Passed: resume-after-write:$boundary"
        if [[ $boundary == "upload:$feed" ]]; then
            name=forward-repair/served-split
            seed_readback_case
            run_retention_attempt 137 'Rolling latest-main release branch: exists' "$writes" \
                ASSET_DIR="$candidate" DEATH_AT="upload:$feed"
            run_retention_attempt 1 'Update Latest tag ref failed.' PATCH ASSET_DIR="$candidate" FAIL_REF_UPDATE=1 GH_TOKEN=fixture-redaction-canary
            [[ $(<"$state/tag-sha") == "$old_sha" ]]
            run_retention_attempt 0 'Latest publish completed' $'PATCH\nedit'"$cleanup" ASSET_DIR="$candidate"
            matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
            echo "Passed: $name"
        fi
    done <<BOUNDARIES
upload:$saved_setup_copy|old|upload $saved_setup_copy
upload:$saved_sums_copy|old|upload $saved_sums_copy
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
ref-post|partial|POST
BOUNDARIES
    baseline_refusal_cases
    baseline_advance_cases
    restore_cases
    recovery_edge_cases
}

recovery_edge_cases() {
    local name mode before newer_tag=v0.1.1-dev.2.main.136 newer_sha=fedcba9876543210fedcba9876543210fedcba98
    local newer_full="sidenote-${newer_tag#v}-latest-full.nupkg" newer_delta="sidenote-${newer_tag#v}-latest-delta.nupkg"
    local saved_setup_copy="sidenote-latest-Setup.exe.previous-${old_version#v}"
    local saved_sums_copy="SHA256SUMS.previous-${old_version#v}"
    local restore_pair="upload $setup"$'\n'"upload $sums"

    # Interrupted restore at each write boundary after both shared assets were overwritten.
    for mode in "clobber:$setup" "upload:$setup" "clobber:$sums" "upload:$sums"; do
        name="interrupted-restore-recovers/$mode"
        seed_readback_case
        run_retention_attempt 137 'Rolling latest-main release branch: exists' "${writes%$'\n'*}" \
            ASSET_DIR="$candidate" DEATH_AT="upload:$sums"
        local interrupted_expected
        case $mode in
            "clobber:$setup") interrupted_expected="upload $setup" ;;
            "upload:$setup") interrupted_expected="upload $setup" ;;
            "clobber:$sums") interrupted_expected="$restore_pair" ;;
            "upload:$sums") interrupted_expected="$restore_pair" ;;
        esac
        run_retention_attempt 137 'Rolling latest-main release branch: exists' "$interrupted_expected" \
            ASSET_DIR="$candidate" DEATH_AT="interrupted-restore-$mode"
        if [[ $mode == "upload:$sums" ]]; then
            # Both shared files now match the saved copies, so the next run skips restore.
            run_retention_attempt 0 'Latest publish completed' "$shared_resume_writes"$'\nPATCH\nedit'"$cleanup" \
                ASSET_DIR="$candidate"
        else
            run_retention_attempt 0 'Latest publish completed' "$restore_resume_writes"$'\nPATCH\nedit'"$cleanup" \
                ASSET_DIR="$candidate"
        fi
        matches_generation "$candidate" "$RELEASE_TAG" "$RELEASE_SHA"
        echo "Passed: $name"
    done

    # Tampered or mismatched saved copies refuse with zero writes.
    for mode in tampered-setup tampered-sums wrong-version-name wrong-version-sums; do
        name="recovery-refuses-invalid-saved-copies/$mode"
        seed_readback_case
        run_retention_attempt 137 'Rolling latest-main release branch: exists' "${writes%$'\n'*}" \
            ASSET_DIR="$candidate" DEATH_AT="upload:$sums"
        case $mode in
            tampered-setup) printf 'tampered\n' >> "$remote/$saved_setup_copy" ;;
            tampered-sums) printf 'tampered\n' >> "$remote/$saved_sums_copy" ;;
            wrong-version-name)
                mv -- "$remote/$saved_setup_copy" "$remote/sidenote-latest-Setup.exe.previous-0.1.1-dev.2.main.133"
                mv -- "$remote/$saved_sums_copy" "$remote/SHA256SUMS.previous-0.1.1-dev.2.main.133"
                ;;
            wrong-version-sums)
                sed -i "s/0\.1\.1-dev\.2\.main\.134/0.1.1-dev.2.main.133/g" "$remote/$saved_sums_copy"
                ;;
        esac
        before=$(RELEASE_STATE=exists asset_inventory "$remote"/*)
        run_retention_attempt 1 "$baseline_error" '' ASSET_DIR="$candidate"
        [[ $(RELEASE_STATE=exists asset_inventory "$remote"/*) == "$before" &&
            $(<"$state/tag-sha") == "$old_sha" &&
            $(<"$state/title") == "Sidenote latest $old_version" ]]
        cmp -- "$state/notes" <(seed_notes "$old_version" "$old_sha")
        echo "Passed: $name"
    done

    # A newer build arriving after an interrupted overwrite recovers cleanly from the saved copies.
    name=newer-build-recovers-after-interrupted-overwrite
    seed_readback_case
    run_retention_attempt 137 'Rolling latest-main release branch: exists' "${writes%$'\n'*}" \
        ASSET_DIR="$candidate" DEATH_AT="upload:$sums"
    local newer_resume_writes
    newer_resume_writes="$restore_pair"$'\n'"$(saved_upload_writes "$old_version")"$'\n'$(printf 'upload %s\n' "$newer_delta" "$newer_full" "$setup" "$sums" "$feed")
    local newer_cleanup=$'\n'"delete-asset sidenote-0.1.1-dev.2.main.133-latest-full.nupkg"$'\n'"delete-asset $oldest"$'\n'"delete-asset $pending"$'\n'"$(saved_delete_writes "$old_version")"
    run_retention_attempt 0 'Latest publish completed' "$newer_resume_writes"$'\nPATCH\nedit'"$newer_cleanup" \
        ASSET_DIR="$tmp/newer" RELEASE_TAG="$newer_tag" RELEASE_SHA="$newer_sha"
    matches_generation "$tmp/newer" "$newer_tag" "$newer_sha"
    echo "Passed: $name"
}

readback_cases
