#!/usr/bin/env bash
set -euo pipefail

[[ ${DRY_RUN:-} == 0 || ${DRY_RUN:-} == 1 ]] || { echo 'DRY_RUN must be exactly 0 or 1.' >&2; exit 1; }
event=${GITHUB_EVENT_NAME:-}
intent=${RELEASE_INTENT:-}
latest_run=false
if [[ $intent == manual-latest && ( $event == schedule || $event == workflow_dispatch ) ]]; then latest_run=true; fi
[[ $DRY_RUN != 0 || $event == push || $latest_run == true ]] || {
    echo 'DRY_RUN=0 requires a tag push or a scheduled or dispatched Latest run.' >&2
    exit 1
}

tag=${RELEASE_TAG:?Set RELEASE_TAG}
repo=${GITHUB_REPOSITORY:?Set GITHUB_REPOSITORY}
sha=${RELEASE_SHA:-${GITHUB_SHA:?Set GITHUB_SHA}}
stable='^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$'
dev='^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)-dev\.(0|[1-9][0-9]*)$'
latest="${dev%$}\\.main\\.([1-9][0-9]*)\$"
if [[ $intent == manual-latest ]]; then
    positive='^[1-9][0-9]*$'
    if ! [[ $event == pull_request || ( $latest_run == true && ${GITHUB_REF:-} == refs/heads/main ) ]]; then
        echo 'Manual Latest requires a PR dry run or a scheduled or dispatched run on main.' >&2
        exit 1
    fi
    if ! [[ ${RELEASE_CI_RUN_ID:-} =~ $positive && ${RELEASE_CI_ATTEMPT:-} =~ $positive &&
        ${RELEASE_CI_RUN_NUMBER:-} =~ $positive && ${RELEASE_CI_SHA:-} =~ ^[0-9a-f]{40}$ &&
        v${RELEASE_LATEST_BASE:-} =~ $dev ]]; then
        echo 'Manual Latest requires complete CI selection and a frozen base.' >&2
        exit 1
    fi
    if [[ ${RELEASE_SHA:-} != "$RELEASE_CI_SHA" ]]; then
        echo 'Manual Latest source does not match the selected CI commit.' >&2
        exit 1
    fi
    if [[ ${RELEASE_VERSION:-} != "$RELEASE_LATEST_BASE.main.$RELEASE_CI_RUN_NUMBER" ]]; then
        echo 'Manual Latest package version does not match the frozen CI identity.' >&2
        exit 1
    fi
    if [[ $tag != "v$RELEASE_VERSION" ]]; then
        echo 'Manual Latest tag does not match the frozen CI identity.' >&2
        exit 1
    fi
    channel=latest
elif [[ -n $intent ]]; then
    echo 'Unexpected release intent.' >&2
    exit 1
elif [[ $tag =~ $stable ]]; then
    channel=stable
elif [[ $tag =~ $dev ]]; then
    channel=dev
else
    echo "Unexpected release tag: $tag" >&2
    exit 1
fi

if [[ ${1:-} == --validate-manual-context ]]; then
    [[ $intent == manual-latest ]] || { echo 'Expected manual Latest intent.' >&2; exit 1; }
    printf 'Validated %s from CI run %s attempt %s (%s).\n' "$tag" "$RELEASE_CI_RUN_ID" "$RELEASE_CI_ATTEMPT" "$sha"
    exit 0
fi

published_feed_version='select(length == 1) | .[0] |
    [.Assets | arrays[] | select(.Type == "Full")] | select(length == 1) | .[0] |
    select(.PackageId == "sidenote" and (.Version | type) == "string") |
    select(.FileName == ("sidenote-" + .Version + "-latest-full.nupkg")) | .Version'

if [[ ${1:-} == --check-published ]]; then
    # Mirrors the identical-tag branch of the publish below, so a skipped build is one the publish would not use.
    [[ $intent == manual-latest ]] || { echo 'Expected manual Latest intent.' >&2; exit 1; }
    needed=true
    ref_object=$(gh api "repos/$repo/git/matching-refs/tags/latest-main" |
        jq -er '[.[] | select(.ref == "refs/tags/latest-main") | .object | "\(.sha) \(.type)"] |
            if length == 0 then "missing" elif length == 1 then .[0] else error("ambiguous") end') ||
        { echo 'Failed to look up the latest-main tag.' >&2; exit 1; }
    read -r ref_sha ref_type <<< "$ref_object"
    if [[ $ref_type == tag ]]; then
        ref_sha=$(gh api "repos/$repo/git/tags/$ref_sha" --jq .object.sha) ||
            { echo 'Failed to dereference the latest-main tag.' >&2; exit 1; }
    fi
    if [[ $ref_object == missing ]]; then
        reason='latest-main does not exist yet'
    elif [[ $ref_sha != "$sha" ]]; then
        reason="latest-main is at $ref_sha"
    else
        published_name=$(gh release view latest-main --repo "$repo" --json isDraft,name,assets |
            jq -er 'select(.isDraft == false and any(.assets[]; .name == "releases.latest.json")) | .name') || {
            echo "latest-main is at $sha, but its release is not a published Latest feed; repair it before publishing." >&2
            exit 1
        }
        feed_version=$(gh release download latest-main --repo "$repo" --pattern releases.latest.json --output - |
            jq -ers "$published_feed_version") ||
            { echo 'Could not identify the published Latest package version.' >&2; exit 1; }
        if [[ $feed_version == "$RELEASE_VERSION" && $published_name != "Sidenote latest $tag" ]]; then
            reason="the publish of $tag at $sha was interrupted"
        else
            needed=false
            reason="latest-main already publishes $sha as v$feed_version"
        fi
    fi
    echo "Latest build needed: $needed ($reason)."
    if [[ -n ${GITHUB_OUTPUT:-} ]]; then echo "needed=$needed" >> "$GITHUB_OUTPUT"; fi
    exit 0
fi
asset_dir=${ASSET_DIR:?Set ASSET_DIR}
runner_temp=${RUNNER_TEMP:?Set RUNNER_TEMP}

notes_source="docs/releases/$tag.md"
notes_file="$runner_temp/sidenote-$tag-notes.md"
if [[ $channel == latest ]]; then
    printf 'Latest build %s from main commit %s.\n' "$tag" "$sha" > "$notes_file"
elif [[ -f $notes_source ]]; then
    cat "$notes_source" > "$notes_file"
elif [[ $event == push ]]; then
    echo "Missing required release notes: $notes_source" >&2
    exit 1
else
    echo "$notes_source is missing; using placeholder notes for this dry run."
    printf 'Placeholder release notes for %s.\n' "$tag" > "$notes_file"
fi
cat >>"$notes_file" <<'NOTES'

## Verify your download

Download `SHA256SUMS` from the same release, then run `Get-FileHash <file> -Algorithm SHA256` in PowerShell and compare the result with the matching line in `SHA256SUMS`.
NOTES
echo "Built release notes for $tag at $notes_file"

shopt -s nullglob
assets=("$asset_dir"/*)
if (( ${#assets[@]} == 0 )); then
    echo "No release files were downloaded to $asset_dir." >&2
    exit 1
fi

print_command() {
    printf 'Would run:'
    printf ' %q' "$@"
    printf '\n'
}

run_write() {
    if [[ $DRY_RUN == 0 ]]; then "$@"; else print_command "$@"; fi
}

version_cmp() {
    local left=$1 right=$2 count=$3 regex=$4 i left_part right_part LC_ALL=C
    [[ $left =~ $regex ]] || return 1
    local -a left_parts=("${BASH_REMATCH[@]:1:$count}")
    [[ $right =~ $regex ]] || return 1
    local -a right_parts=("${BASH_REMATCH[@]:1:$count}")
    for ((i = 0; i < count; i++)); do
        # Compare canonical decimal components without converting them to fixed-width integers.
        left_part=${left_parts[i]} right_part=${right_parts[i]}
        if (( ${#left_part} < ${#right_part} )); then printf '%s\n' -1; return 0; fi
        if (( ${#left_part} > ${#right_part} )); then printf '%s\n' 1; return 0; fi
        if [[ $left_part < $right_part ]]; then printf '%s\n' -1; return 0; fi
        if [[ $left_part > $right_part ]]; then printf '%s\n' 1; return 0; fi
    done
    printf '%s\n' 0
}

read_err="$runner_temp/release-publish-read.$$.err"
lookup_out="$runner_temp/release-publish-lookup.$$.out"

read_or_fail() {
    local message=$1
    shift
    if "$@" 2>"$read_err"; then return 0; fi
    cat "$read_err" >&2
    echo "$message" >&2
    return 1
}

lookup_or_missing() {
    local missing_re=$1 message=$2
    shift 2
    if "$@" >"$lookup_out" 2>"$read_err"; then
        cat "$lookup_out"
        return 0
    fi
    if grep -qiE "$missing_re" "$lookup_out" "$read_err"; then return 1; fi
    cat "$lookup_out" "$read_err" >&2
    echo "$message" >&2
    return 2
}

remote_tag_sha() {
    local object_info object_sha object_type
    object_info=$(read_or_fail "Failed to resolve remote tag $tag." gh api "repos/$repo/git/ref/tags/$tag" --jq '.object.sha + " " + .object.type') || return 1
    read -r object_sha object_type <<<"$object_info"
    if [[ $object_type == tag ]]; then
        object_sha=$(read_or_fail "Failed to dereference annotated tag $tag." gh api "repos/$repo/git/tags/$object_sha" --jq .object.sha) || return 1
    fi
    printf '%s\n' "$object_sha"
}

compare_status() {
    local base=$1 head=$2
    read_or_fail "Failed to compare $base with $head." \
        gh api "repos/$repo/compare/$base...$head?per_page=1" --jq .status
}

latest_inventory() {
    read_or_fail 'Failed to list Latest assets.' gh release view latest-main --repo "$repo" --json assets |
        jq -ers '
            def valid_asset:
                type == "object" and
                (.name | type == "string" and length > 0 and (test("[[:cntrl:]]") | not)) and
                (.digest | type == "string" and length == 71 and test("^sha256:[0-9a-f]{64}$"));
            def valid_inventory:
                type == "object" and (.assets |
                    type == "array" and all(.[]; valid_asset) and
                    (map(.name) | length == (unique | length)));
            if length == 1 and (.[0] | valid_inventory) then
                .[0].assets | map(.name + "\t" + .digest) | join("\n")
            else error("Malformed Latest asset inventory") end'
}

retained_latest_version() {
    local pattern=$1 highest= name version
    shift
    for name; do
        if [[ $name == *-full.nupkg && $name =~ $pattern ]]; then
            version=${BASH_REMATCH[1]}
            if [[ -z $highest ]] || [[ $(version_cmp "v$version" "v$highest" 5 "$latest") == 1 ]]; then
                highest=$version
            fi
        fi
    done
    [[ -n $highest ]] || { echo 'No usable retained Latest full package.' >&2; return 1; }
    printf '%s\n' "$highest"
}

published_latest_version() {
    read_or_fail 'Failed to download the published Latest feed.' gh release download latest-main \
        --repo "$repo" --pattern releases.latest.json --output - |
        jq -ers "$published_feed_version" || {
        echo 'Could not identify the published Latest package version.' >&2
        return 1
    }
}

latest_asset_matches() {
    local asset=$1 checksum
    checksum=$(sha256sum -- "$asset") || return 1
    [[ ${existing[${asset##*/}]-} == "sha256:${checksum%% *}" ]]
}

load_latest_inventory() {
    local -n target=$1
    local name digest
    target=()
    while IFS=$'\t' read -r name digest; do
        if [[ -n $name ]]; then target[$name]=$digest; fi
    done <<< "$2"
}

validate_saved_latest_shared() {
    local -n asset_digests=$1
    local version=$2 setup_copy=$3 sums_copy=$4 setup_asset=$5 sums_asset=$6
    local full="sidenote-$version-latest-full.nupkg" delta="sidenote-$version-latest-delta.nupkg"
    local line checksum name inventory_sum setup_sum
    local -A saved=()
    local checksum_line='^([0-9a-f]{64})  ([A-Za-z0-9._-]+)$'
    checksum=$(sha256sum -- "$setup_copy") || return 1
    setup_sum=${checksum%% *}
    [[ ${asset_digests[$setup_asset]-} == "sha256:$setup_sum" ]] || return 1
    checksum=$(sha256sum -- "$sums_copy") || return 1
    [[ ${asset_digests[$sums_asset]-} == "sha256:${checksum%% *}" ]] || return 1
    while IFS= read -r line || [[ -n $line ]]; do
        [[ $line =~ $checksum_line ]] || return 1
        checksum=${BASH_REMATCH[1]} name=${BASH_REMATCH[2]}
        case $name in releases.latest.json|sidenote-latest-Setup.exe|"$full"|"$delta") ;; *) return 1 ;; esac
        [[ ! ${saved[$name]+x} ]] || return 1
        saved[$name]=$checksum
    done < "$sums_copy"
    for name in releases.latest.json "$full"; do
        inventory_sum=${asset_digests[$name]-}
        [[ $inventory_sum == sha256:* && ${saved[$name]-} == "${inventory_sum#sha256:}" ]] || return 1
    done
    [[ ${saved[sidenote-latest-Setup.exe]-} == "$setup_sum" ]] || return 1
    if [[ ${saved[$delta]+x} || ${asset_digests[$delta]+x} ]]; then
        inventory_sum=${asset_digests[$delta]-}
        [[ $inventory_sum == sha256:* && ${saved[$delta]-} == "${inventory_sum#sha256:}" ]] || return 1
    fi
}

prepare_interrupted_latest_shared_restore() {
    local version=$1 setup_asset=$2 sums_asset=$3 dest=$4 digests_name=$5
    local release setup_file="$dest/sidenote-latest-Setup.exe" sums_file="$dest/SHA256SUMS"
    mkdir -- "$dest" || return 1
    release=$(authenticated_latest_read "$public_api/releases/tags/latest-main") || return 1
    latest_asset_read "$release" "$setup_asset" > "$setup_file" &&
        latest_asset_read "$release" "$sums_asset" > "$sums_file" &&
        validate_saved_latest_shared "$digests_name" "$version" "$setup_file" "$sums_file" "$setup_asset" "$sums_asset"
}

print_latest_ref_failure_headers() {
    local line secret
    LC_ALL=C awk '
        { sub(/\r$/, "") }
        NR == 1 {
            if ($0 !~ /^HTTP\/[0-9]+(\.[0-9]+)? [45][0-9][0-9]( |$)/) exit
            next
        }
        /^$/ {
            if (id_count == 1 && length(id) <= 80 && id ~ /^[0-9A-Fa-f]+(:[0-9A-Fa-f]+)+$/) print "X-GitHub-Request-Id: " id
            permission = "[a-z][a-z0-9_]*=(read|write|admin)"
            if (permissions_count == 1 && length(permissions) <= 256 && permissions ~ ("^" permission "([,;] *" permission ")*$"))
                print "X-Accepted-GitHub-Permissions: " permissions
            exit
        }
        /./ {
            colon = index($0, ":")
            if (!colon || $0 ~ /^[ \t]/) exit
            key = tolower(substr($0, 1, colon - 1))
            if (key ~ /[ \t]$/) exit
            value = substr($0, colon + 1)
            sub(/^[ \t]+/, "", value)
            if (key == "x-github-request-id") { ++id_count; id = value }
            if (key == "x-accepted-github-permissions") { ++permissions_count; permissions = value }
        }' "$1" | while IFS= read -r line; do
        for secret in "${GH_TOKEN:-}" "${GITHUB_TOKEN:-}" "${GH_ENTERPRISE_TOKEN:-}" "${GITHUB_ENTERPRISE_TOKEN:-}"; do
            if [[ -n $secret && $line == *"$secret"* ]]; then continue 2; fi
        done
        printf '%s\n' "$line"
    done
}

latest_write() {
    local operation=$1 line detail= status= code= secret response=/dev/null conflict=false
    local api_re='^(gh: [^[:cntrl:]]*) \(HTTP ([0-9]{3})\)$'
    local release_re='^(gh: )?HTTP ([0-9]{3})(: ([^[:cntrl:]]*))?( \(https?://[^[:space:]]+\))?$'
    shift
    if [[ $DRY_RUN == 1 ]]; then print_command "$@"; return; fi
    if [[ $operation == 'Update Latest tag ref' ]]; then response=$lookup_out; fi
    if GH_DEBUG= "$@" >"$response" 2>"$read_err"; then return 0; fi
    while IFS= read -r line || [[ -n $line ]]; do
        if [[ $line =~ $api_re ]]; then
            code=${BASH_REMATCH[2]} line=${BASH_REMATCH[1]}
        elif [[ $line =~ $release_re ]]; then
            code=${BASH_REMATCH[2]} line=${BASH_REMATCH[4]:-GitHub API refused the request.}
            line=${line%% \(http*}
        else
            if [[ -z $detail && $line == 'gh: '* && $line != *[[:cntrl:]]* ]]; then detail=$line; fi
            continue
        fi
        if [[ -z $status ]]; then status=$code detail=$line
        elif [[ $status != "$code" ]]; then conflict=true; fi
    done < "$read_err"
    local authorization='(^|[^[:alnum:]])(proxy-)?authorization[[:blank:]]*:'
    if [[ ${detail,,} =~ $authorization ]]; then detail='[redacted header]'; fi
    for secret in "${GH_TOKEN:-}" "${GITHUB_TOKEN:-}" "${GH_ENTERPRISE_TOKEN:-}" "${GITHUB_ENTERPRISE_TOKEN:-}"; do
        [[ -z $secret ]] || detail=${detail//"$secret"/[redacted]}
    done
    if [[ $response == "$lookup_out" && $status == 403 && $conflict == false ]] &&
        awk '{ sub(/\r$/, "") }
             NR == 1 { refused = /^HTTP\/[0-9]+(\.[0-9]+)? 403( |$)/ }
             /^HTTP\// { responses++ } /^$/ { complete = 1 }
             END { exit !(refused && complete && responses == 1) }' "$response"; then
        latest_failure_http=403
    fi
    printf '%s failed.\n%s%s\n' "$operation" "${detail:0:240}" "${status:+ (HTTP $status)}" >&2
    if [[ $response == "$lookup_out" ]]; then print_latest_ref_failure_headers "$response" >&2; fi
    return 1
}

public_api="https://api.github.com/repos/$repo"
public_release_page="https://github.com/$repo/releases/tag/latest-main"
public_downloads="https://github.com/$repo/releases/download/latest-main"
public_read() {
    local headers="$readback_dir/public-read-headers" status=0
    : > "$headers" || return 1
    GH_TOKEN= GITHUB_TOKEN= GH_ENTERPRISE_TOKEN= GITHUB_ENTERPRISE_TOKEN= \
        curl --disable --fail --silent --location --proto '=https' --proto-redir '=https' --dump-header "$headers" \
        --retry 2 --retry-max-time 30 --max-time 45 -H 'Cache-Control: no-cache' -H "Accept: $2" "$1" || status=$?
    (( status != 0 )) || return 0
    printf 'Public Latest read failed for %s: curl exit %d, %s.\n' "${1##*/}" "$status" \
        "$(describe_public_response "$headers")" >&2
    return 1
}

# Print only the last response's status and rate-limit headers; other headers stay out of the log.
describe_public_response() {
    LC_ALL=C awk '
        { sub(/\r$/, "") }
        /^HTTP\/[0-9.]+ [0-9][0-9][0-9]( |$)/ { status = "HTTP " $2; limits = ""; next }
        tolower($1) ~ /^(retry-after|x-ratelimit-(limit|remaining|reset|resource)):$/ && NF == 2 && $2 ~ /^[a-z0-9_]+$/ && length($2) <= 20 {
            limits = limits ", " tolower($1) " " $2
        }
        END { print (status ? status limits : "no HTTP response") }' "$1"
}

latest_asset_read() {
    local id
    id=$(jq -er --arg name "$2" '[.assets[] | select(.name == $name) | .id] |
        select(length == 1) | .[0] | select(type == "number")' <<< "$1") || return 1
    [[ $id =~ ^[1-9][0-9]*$ ]] || return 1
    authenticated_latest_read "$public_api/releases/assets/$id" application/octet-stream
}

authenticated_latest_read() {
    local path=${1#https://api.github.com/}
    if [[ -n ${2:-} ]]; then
        GH_DEBUG= gh api -H "Accept: $2" "$path" 2>/dev/null
    else
        GH_DEBUG= gh api "$path" 2>/dev/null
    fi
}

latest_release_observation() {
    authenticated_latest_read "$public_api/releases/tags/latest-main" |
        jq -ces --argjson proof "$1" --arg title "Sidenote latest v$2" --rawfile notes "$3" '
            select(length == 1 and (.[0] | type == "object")) | .[0] |
            {id,name,body,tag_name,draft,prerelease, assets: (
                .assets | if type == "array" then
                    map(select(.name as $name | any($proof[]; .name == $name)) | {id,name,digest}) | sort_by(.name)
                else [] end)} as $identity |
            { $identity, failed: [
                (if ($identity | (.id|type) == "number" and .id > 0 and .tag_name == "latest-main" and
                    .draft == false and .prerelease == true and .name == $title)
                    then empty else "release metadata" end),
                (if .body == $notes then empty else "notes" end),
                (if (.assets | type == "array") and
                    ($identity.assets | all(.[]; (.id | type == "number" and . > 0))) and
                    ($identity.assets | map(.name)) == ($proof | map(.name))
                    then empty else "asset inventory" end),
                ($proof[] as $file | select(any($identity.assets[]; .name == $file.name and .digest == $file.digest) | not)
                    | "asset digest \($file.name)")
            ]}' 2>/dev/null
}

latest_release_meta() {
    latest_release_observation "$@" | jq -ce 'select(.failed == []) | .identity'
}

latest_ref() {
    local endpoint="$public_api/git/ref/tags/latest-main" object oid type depth first=
    for ((depth=0; depth<8; depth++)); do
        object=$(authenticated_latest_read "$endpoint" | jq -ers 'select(length == 1) | .[0].object | [.sha,.type] | join(" ")') || return 1
        read -r oid type <<< "$object"
        [[ $oid =~ ^[0-9a-f]{40}$ ]] || return 1
        first=${first:-$oid}
        if [[ $type == commit ]]; then printf '%s %s\n' "$first" "$oid"; return 0; fi
        [[ $type == tag ]] || return 1
        endpoint="$public_api/git/tags/$oid"
    done
    return 1
}

latest_file_proof() {
    local file checksum
    for file; do
        checksum=$(sha256sum -- "$file") || exit 1
        printf '%s\tsha256:%s\n' "${file##*/}" "${checksum%% *}"
    done | jq -Rnc '[inputs | split("\t") | {name:.[0],digest:.[1]}] | sort_by(.name)'
}

record_latest_readback_failure() {
    # The bounded candidate worker leaves its diagnosis readable after timeout kills it.
    [[ -n ${observation_failure_file:-} ]] || return 0
    printf '%s\n' "$1" > "$observation_failure_file.tmp" &&
        mv -- "$observation_failure_file.tmp" "$observation_failure_file"
}

check_public_latest_identity() {
    local -n observed_meta=$1 observed_ref=$2
    local proof=$3 version=$4 notes=$5 target=$6 expected_ref=$7 observation failed
    local prefix=${8:-}
    readback_step="${prefix}release metadata"
    if observation=$(latest_release_observation "$proof" "$version" "$notes"); then
        failed=$(jq -r '.failed | join(", ")' <<< "$observation") || return 1
        observed_meta=$(jq -c '.identity' <<< "$observation") || return 1
    else
        failed='release metadata'
    fi
    if [[ -n $failed ]]; then record_latest_readback_failure "$prefix$failed"; fi
    if ! observed_ref=$(latest_ref) ||
        [[ $observed_ref != *" $target" || $observed_ref != "${expected_ref:-$observed_ref}" ]]; then
        failed="${failed:+$failed, }tag ref"
    fi
    if [[ -n $failed ]]; then
        readback_step="$prefix$failed"
        record_latest_readback_failure "$readback_step"
        return 1
    fi
}

verify_public_latest() {
    local version=$1 target=$2 dest=$3 proof=$4 notes=$5 expected=${6:-} expected_ref=${7:-}
    local meta ref final_meta final_ref line name checksum file kind packages
    local full="sidenote-$1-latest-full.nupkg" delta="sidenote-$1-latest-delta.nupkg"
    local -A seen=()
    local checksum_line='^([0-9a-f]{64})  ([A-Za-z0-9._-]+)$'
    readback_step='readback staging'
    mkdir -- "$dest" || return 1
    check_public_latest_identity meta ref "$proof" "$version" "$notes" "$target" "$expected_ref" || return 1
    readback_step='asset download SHA256SUMS'
    latest_asset_read "$meta" SHA256SUMS > "$dest/SHA256SUMS" || return 1
    readback_step='SHA256SUMS contents'
    while IFS= read -r line || [[ -n $line ]]; do
        [[ $line =~ $checksum_line ]] || return 1
        checksum=${BASH_REMATCH[1]} name=${BASH_REMATCH[2]}
        case $name in releases.latest.json|sidenote-latest-Setup.exe|"$full"|"$delta") ;; *) return 1 ;; esac
        [[ ! ${seen[$name]+x} ]] || return 1
        seen[$name]=$checksum
        readback_step="asset download $name"
        latest_asset_read "$meta" "$name" > "$dest/$name" && [[ -s $dest/$name ]] || return 1
        readback_step='SHA256SUMS contents'
    done < "$dest/SHA256SUMS"
    [[ ${seen[releases.latest.json]+x} && ${seen[sidenote-latest-Setup.exe]+x} && ${seen[$full]+x} ]] || return 1
    local failed= actual
    for name in "${!seen[@]}"; do
        if ! actual=$(sha256sum -- "$dest/$name") || [[ ${actual%% *} != "${seen[$name]}" ]]; then
            failed="${failed:+$failed, }asset digest $name"
            record_latest_readback_failure "$failed"
        fi
    done
    if [[ -n $failed ]]; then readback_step=$failed; return 1; fi
    readback_step='SHA256SUMS contents'
    (cd "$dest" && sha256sum --strict --status -c SHA256SUMS) || return 1
    readback_step='feed package identities'
    packages=$(for kind in Full Delta; do
        name="sidenote-$version-latest-${kind,,}.nupkg"
        [[ ${seen[$name]+x} ]] || continue
        jq -cn --arg type "$kind" --arg version "$version" --arg name "$name" \
            --arg hash "${seen[$name]}" --argjson size "$(wc -c < "$dest/$name")" \
            '{Type:$type, PackageId:"sidenote", Version:$version, FileName:$name, Size:$size, SHA256:$hash}' || exit 1
    done | jq -cs 'sort_by(.FileName)') || return 1
    jq -es --argjson packages "$packages" 'length == 1 and (.[0].Assets |
        type == "array" and (map({Type, PackageId, Version, FileName, Size, SHA256:(.SHA256 | ascii_downcase)}) |
        sort_by(.FileName)) == $packages)' "$dest/releases.latest.json" >/dev/null || return 1
    if [[ -n $expected ]]; then
        local -a expected_files=("$expected"/*)
        (( ${#seen[@]} + 1 == ${#expected_files[@]} )) || return 1
        for file in "${expected_files[@]}"; do
            name=${file##*/}
            if ! cmp -s -- "$file" "$dest/$name"; then
                failed="${failed:+$failed, }asset digest $name"
                record_latest_readback_failure "$failed"
            fi
        done
        if [[ -n $failed ]]; then readback_step=$failed; return 1; fi
    else
        readback_step='authenticated asset digests'
        local downloaded
        downloaded=$(latest_file_proof "$dest"/*) && [[ $downloaded == "$proof" ]] || return 1
    fi
    check_public_latest_identity final_meta final_ref "$proof" "$version" "$notes" "$target" "$ref" 'final ' || return 1
    if [[ $final_meta != "$meta" ]]; then
        readback_step='final asset inventory'
        if [[ $(jq -r '.id' <<< "$final_meta") != "$(jq -r '.id' <<< "$meta")" ]]; then
            readback_step='final release metadata'
        fi
        return 1
    fi
    printf '%s\n' "$meta"
}

check_public_latest_access() {
    local package="sidenote-$1-latest-full.nupkg" proof=$2 checksum
    readback_step='public release page'
    public_read "$public_release_page" text/html >/dev/null || return 1
    # Only the package name is unique to its version; the shared names can serve a cached older file.
    readback_step="public download $package"
    checksum=$(public_read "$public_downloads/$package" application/octet-stream | sha256sum) || return 1
    jq -e --arg name "$package" --arg digest "sha256:${checksum%% *}" \
        'any(.[]; .name == $name and .digest == $digest)' <<< "$proof" >/dev/null
}

readonly LATEST_READBACK_ATTEMPTS=4 LATEST_READBACK_DEADLINE=60 LATEST_READBACK_PAUSE=5

observe_latest_candidate() {
    local proof=$1 attempt readback_step
    local observation_failure_file="$readback_dir/last-failure"
    for ((attempt=1; attempt<=LATEST_READBACK_ATTEMPTS; attempt++)); do
        if verify_public_latest "${tag#v}" "$sha" "$readback_dir/candidate-$attempt" "$proof" "$notes_file" "$asset_dir" >/dev/null &&
            check_public_latest_access "${tag#v}" "$proof"; then
            return 0
        fi
        record_latest_readback_failure "$readback_step"
        printf 'Public Latest observation %d/%d failed at %s.\n' "$attempt" "$LATEST_READBACK_ATTEMPTS" "$readback_step" >&2
        if (( attempt < LATEST_READBACK_ATTEMPTS )); then sleep "$LATEST_READBACK_PAUSE"; fi
    done
    return 1
}

verify_latest_candidate() {
    [[ $DRY_RUN == 0 ]] || return 0
    local proof status=0 failure='no completed observation'
    proof=$(latest_file_proof "${assets[@]}") || { echo 'Could not hash the proved Latest assets.' >&2; return 1; }
    export tag sha readback_dir notes_file asset_dir public_api public_release_page public_downloads
    export LATEST_READBACK_ATTEMPTS LATEST_READBACK_PAUSE
    export -f observe_latest_candidate verify_public_latest check_public_latest_identity latest_release_observation \
        record_latest_readback_failure latest_ref public_read authenticated_latest_read latest_asset_read \
        check_public_latest_access describe_public_response latest_file_proof
    timeout -k 1s "${LATEST_READBACK_DEADLINE}s" bash -O nullglob -euo pipefail -c 'observe_latest_candidate "$1"' bash "$proof" || status=$?
    if (( status != 0 )); then
        if [[ -f $readback_dir/last-failure ]]; then failure=$(<"$readback_dir/last-failure"); fi
        if (( status == 124 || status == 137 )); then echo 'Public Latest readback deadline reached.' >&2; fi
        printf 'Public Latest readback failed for the proved generation at %s.\n' "$failure" >&2
        return 1
    fi
    echo "Verified public Latest feed, Setup, checksums, packages, tag and notes for $tag ($sha)."
}

capture_latest_baseline() {
    local ref proof meta public_meta end_meta end_ref name digest
    local full="sidenote-$published_version-latest-full.nupkg" delta="sidenote-$published_version-latest-delta.nupkg"
    local snapshot_notes="$readback_dir/previous.notes"
    local -A existing=()
    while IFS=$'\t' read -r name digest; do
        if [[ -n $name ]]; then existing[$name]=$digest; fi
    done <<< "$inventory"
    ref=$(latest_ref) || return 1
    { printf 'Latest build v%s from main commit %s.\n' "$published_version" "${ref##* }"; tail -n +2 "$notes_file"; } >"$snapshot_notes" || return 1
    proof=$(for name in releases.latest.json sidenote-latest-Setup.exe SHA256SUMS "$full" "$delta"; do
        digest=${existing[$name]-}
        if [[ $name == "$delta" && -z $digest ]]; then continue; fi
        [[ -n $digest ]] || exit 1
        printf '%s\t%s\n' "$name" "$digest"
    done | jq -Rnc '[inputs | split("\t") | {name:.[0],digest:.[1]}] | sort_by(.name)') || return 1
    meta=$(latest_release_meta "$proof" "$published_version" "$snapshot_notes") &&
        public_meta=$(verify_public_latest "$published_version" "${ref##* }" "$readback_dir/previous" "$proof" "$snapshot_notes" '' "$ref") &&
        end_meta=$(latest_release_meta "$proof" "$published_version" "$snapshot_notes") &&
        end_ref=$(latest_ref) &&
        [[ $meta == "$public_meta" && $meta == "$end_meta" && $ref == "$end_ref" ]] || return 1
    # The timeout worker returns three lines, with one compact JSON value on each of the last two.
    printf '%s\n' "$ref" "$proof" "$meta"
}

latest_package_identity() {
    jq -ce '.assets |= map(select(.name | endswith(".nupkg")))' <<< "$1"
}

restore_latest_baseline() {
    [[ -n $baseline_ref ]] || return 1
    local current_ref current_meta packages identity public_meta asset
    local previous="$readback_dir/previous" snapshot_notes="$readback_dir/previous.notes"
    packages=$(jq -ce 'map(select(.name | endswith(".nupkg")))' <<< "$baseline_proof") &&
        identity=$(latest_package_identity "$baseline_meta") || return 1
    # gh uploads multiple files concurrently. Restore the feed after the Setup and checksums.
    for asset in sidenote-latest-Setup.exe SHA256SUMS releases.latest.json; do
        current_meta=$(latest_release_meta "$packages" "$published_version" "$snapshot_notes") &&
            current_ref=$(latest_ref) &&
            [[ $current_meta == "$identity" && $current_ref == "$baseline_ref" ]] || return 1
        latest_write "Restore previous Latest $asset" gh release upload latest-main \
            "$previous/$asset" --repo "$repo" --clobber || return 1
    done
    public_meta=$(
        if verify_public_latest "$published_version" "${baseline_ref##* }" "$readback_dir/restored" \
                "$baseline_proof" "$snapshot_notes" "$previous" "$baseline_ref" &&
            check_public_latest_access "$published_version" "$baseline_proof"; then exit 0; fi
        printf 'Public Latest restore observation failed at %s.\n' "$readback_step" >&2
        exit 1
    ) &&
        current_meta=$(latest_release_meta "$baseline_proof" "$published_version" "$snapshot_notes") &&
        current_ref=$(latest_ref) &&
        [[ $current_meta == "$public_meta" && $current_ref == "$baseline_ref" ]] &&
        current_meta=$(latest_package_identity "$public_meta") && [[ $current_meta == "$identity" ]]
}

finish_latest_release() {
    local latest_failure_http=
    if [[ $latest_tag_exists == true && $latest_status != identical ]]; then
        if ! latest_write 'Update Latest tag ref' gh api -X PATCH "repos/$repo/git/refs/tags/latest-main" -f "sha=$sha" -F force=true --silent --include; then
            if [[ $latest_failure_http == 403 ]]; then
                if restore_latest_baseline; then echo 'Previous Latest generation restored and verified.' >&2
                else echo 'Previous Latest generation could not be restored and verified.' >&2; fi
            fi
            return 1
        fi
    elif [[ $latest_tag_exists == false && $rolling_draft == false ]]; then
        latest_write 'Create Latest tag ref' gh api -X POST "repos/$repo/git/refs" -f ref=refs/tags/latest-main -f "sha=$sha" --silent || return 1
    fi
    latest_write 'Edit Latest release metadata' gh release edit latest-main --repo "$repo" --target "$sha" --title "Sidenote latest $tag" \
        --notes-file "$notes_file" --draft=false --prerelease --latest=false || return 1
    verify_latest_candidate
}

obsolete_latest_packages() {
    local package_pattern=$1 name version rows
    local -A retained=(["${tag#v}"]=1)
    shift
    # Visit higher versions first, with each full package ahead of its delta.
    rows=$(
        for name; do
            if [[ $name =~ $package_pattern ]]; then
                printf '%s\t%s\n' "${BASH_REMATCH[1]}" "$name"
            fi
        done | LC_ALL=C sort -t $'\t' -k1,1Vr -k2,2r
    ) || return 1
    while IFS=$'\t' read -r version name; do
        if [[ -z $version || -n ${retained[$version]+x} ]]; then continue; fi
        if [[ $name == *-full.nupkg && ${#retained[@]} -lt 3 ]]; then
            retained[$version]=1
        else
            printf '%s\n' "$name"
        fi
    done <<< "$rows"
}

cleanup_latest_recovery_copies() {
    local name rows
    rows=$(
        for name; do
            if [[ $name == *.previous-* ]]; then printf '%s\n' "$name"; fi
        done | LC_ALL=C sort
    ) || return 1
    while IFS= read -r name; do
        if [[ -n $name ]]; then
            latest_write 'Delete stale Latest asset' gh release delete-asset latest-main "$name" --repo "$repo" --yes
        fi
    done <<< "$rows"
}

cleanup_latest_assets() {
    local obsolete=$1 name rows
    shift
    while IFS= read -r name; do
        if [[ -n $name ]]; then latest_write 'Delete obsolete Latest package' gh release delete-asset latest-main "$name" --repo "$repo" --yes; fi
    done <<< "$obsolete"
    rows=$(
        for name; do
            if [[ $name == *.pending ]]; then printf '%s\n' "$name"; fi
        done | LC_ALL=C sort
    ) || return 1
    while IFS= read -r name; do
        if [[ -n $name ]]; then
            latest_write 'Delete stale Latest asset' gh release delete-asset latest-main "$name" --repo "$repo" --yes
        fi
    done <<< "$rows"
    cleanup_latest_recovery_copies "$@"
}

refresh_latest_release() {
    local asset name digest inventory obsolete published_version published_cmp= published_notes
    local feed_missing=false repair_feed=false repair_shared=false feed="$asset_dir/releases.latest.json"
    local full="$asset_dir/sidenote-${tag#v}-latest-full.nupkg"
    local -A existing=()
    local -a packages=() deferred_full=()
    local baseline_ref= baseline_proof= baseline_meta=
    local -a shared_upload=(gh release upload latest-main "$asset_dir/sidenote-latest-Setup.exe" "$asset_dir/SHA256SUMS" --repo "$repo" --clobber)
    local package_pattern="^sidenote-(${latest:2:-1})-latest-(full|delta)\.nupkg$"
    if [[ $rolling_state == exists ]]; then
        inventory=$(latest_inventory) || exit 1
        load_latest_inventory existing "$inventory"
        if [[ $latest_status == identical && ( $rolling_draft != false || -z ${existing[releases.latest.json]+x} ) ]]; then
            echo 'An identical Latest tag requires a published release and feed.' >&2
            return 1
        fi
        if [[ $rolling_draft == false ]]; then
            if [[ -n ${existing[releases.latest.json]+x} ]]; then
                published_version=$(published_latest_version) || exit 1
            else
                feed_missing=true
                published_version=$(retained_latest_version "$package_pattern" "${!existing[@]}") || exit 1
            fi
            if ! published_cmp=$(version_cmp "$tag" "v$published_version" 5 "$latest"); then
                echo 'Could not identify the published Latest package version.' >&2
                exit 1
            fi
            if [[ $published_cmp == -1 ]]; then
                echo "Package $tag is older than published Latest v$published_version; skipping Latest publish."
                return 0
            elif [[ $latest_status == identical && $published_cmp != 0 ]]; then
                echo "Commit $sha is identical relative to latest-main; skipping Latest publish for a different version."
                return 0
            fi
            if [[ $feed_missing == true && $published_cmp == 0 ]]; then
                [[ -f $feed && -f $full ]] || {
                    echo 'The proved feed or its Latest full package is missing.' >&2
                    exit 1
                }
                repair_feed=true
            fi
        fi
    fi
    if [[ $published_cmp == 0 ]]; then
        local interrupted=false
        if [[ $latest_status == ahead && $rolling_name == 'Sidenote latest v'* &&
            $(version_cmp "$tag" "${rolling_name#Sidenote latest }" 5 "$latest") == 1 ]]; then interrupted=true; fi
        for asset in "${assets[@]}"; do
            if [[ $repair_feed == true && $asset == "$feed" ]]; then continue; fi
            if ! latest_asset_matches "$asset"; then
                if [[ $interrupted == true && ${asset##*/} == @(sidenote-latest-Setup.exe|SHA256SUMS) ]]; then
                    repair_shared=true
                    continue
                fi
                echo "Latest asset ${asset##*/} is missing or differs from the proved package; refusing to resume." >&2
                exit 1
            fi
        done
        obsolete=$(obsolete_latest_packages "$package_pattern" "${!existing[@]}") || exit 1
        if [[ $repair_shared == true ]]; then latest_write 'Repair Latest shared assets' "${shared_upload[@]}"; fi
        if [[ $repair_feed == true ]]; then
            latest_write 'Repair Latest feed' gh release upload latest-main "$feed" --repo "$repo"
        elif [[ $latest_status == identical && $rolling_name == "Sidenote latest $tag" ]]; then
            published_notes=$(read_or_fail 'Failed to read Latest release notes.' gh release view latest-main \
                --repo "$repo" --json isPrerelease,body --jq 'select(.isPrerelease == true) | .body') || exit 1
            if [[ $published_notes == "$(<"$notes_file")" ]]; then
                verify_latest_candidate
                cleanup_latest_recovery_copies "${!existing[@]}"
                echo "Commit $sha is identical relative to latest-main; Latest already publishes the proved package."
                return
            fi
        fi
        finish_latest_release
        cleanup_latest_assets "$obsolete" "${!existing[@]}"
        if [[ $DRY_RUN == 0 ]]; then echo "Latest publish completed for $tag."; fi
        return
    fi
    for asset in "$asset_dir/"*.nupkg; do
        name=${asset##*/}
        if [[ -n ${existing[$name]+x} ]]; then
            if ! latest_asset_matches "$asset"; then
                echo "Existing asset $name differs from the proved package; refusing to replace it." >&2
                exit 1
            fi
        elif [[ $feed_missing == true && $asset == "$full" ]]; then
            deferred_full+=("$asset")
        else
            packages+=("$asset")
        fi
    done
    if [[ $published_cmp == 1 && $feed_missing == false ]]; then
        if [[ $latest_tag_exists != true ]]; then
            if [[ $DRY_RUN == 0 ]]; then
                echo 'Could not verify the previous Latest rollback baseline; refusing to publish.' >&2
                exit 1
            fi
        else
            local saved_setup_name="sidenote-latest-Setup.exe.previous-$published_version"
            local saved_sums_name="SHA256SUMS.previous-$published_version"
            local saved_stage="$runner_temp/latest-readback-dry-run/saved-shared"
            if [[ $DRY_RUN == 0 ]]; then
                if [[ ${existing[$saved_setup_name]+x} && ${existing[$saved_sums_name]+x} &&
                    ( ${existing[sidenote-latest-Setup.exe]-} != "${existing[$saved_setup_name]}" ||
                      ${existing[SHA256SUMS]-} != "${existing[$saved_sums_name]}" ) ]] &&
                    prepare_interrupted_latest_shared_restore "$published_version" "$saved_setup_name" "$saved_sums_name" \
                        "$readback_dir/restored-shared" existing; then
                    latest_write 'Restore interrupted Latest Setup' gh release upload latest-main \
                        "$readback_dir/restored-shared/sidenote-latest-Setup.exe" --repo "$repo" --clobber || exit 1
                    latest_write 'Restore interrupted Latest SHA256SUMS' gh release upload latest-main \
                        "$readback_dir/restored-shared/SHA256SUMS" --repo "$repo" --clobber || exit 1
                    inventory=$(latest_inventory) || exit 1
                    load_latest_inventory existing "$inventory"
                fi
                local baseline
                if baseline=$(
                    export inventory published_version readback_dir notes_file public_api
                    export -f capture_latest_baseline latest_ref latest_release_meta latest_release_observation authenticated_latest_read \
                        verify_public_latest check_public_latest_identity record_latest_readback_failure latest_asset_read latest_file_proof
                    timeout -k 1s 25s bash -O nullglob -euo pipefail -c capture_latest_baseline
                ); then
                    { read -r baseline_ref; read -r baseline_proof; read -r baseline_meta; } <<< "$baseline"
                else
                    echo 'Could not verify the previous Latest rollback baseline; refusing to publish.' >&2
                    exit 1
                fi
                saved_stage="$readback_dir/saved-shared"
                mkdir -- "$saved_stage" &&
                    cp -- "$readback_dir/previous/sidenote-latest-Setup.exe" "$saved_stage/$saved_setup_name" &&
                    cp -- "$readback_dir/previous/SHA256SUMS" "$saved_stage/$saved_sums_name" || exit 1
            fi
            # Keep a verified rollback copy until the replacement generation passes public readback.
            # gh uploads multiple files concurrently; save Setup before SHA256SUMS.
            latest_write 'Save previous Latest Setup' gh release upload latest-main \
                "$saved_stage/$saved_setup_name" --repo "$repo" --clobber
            latest_write 'Save previous Latest SHA256SUMS' gh release upload latest-main \
                "$saved_stage/$saved_sums_name" --repo "$repo" --clobber
            if [[ $DRY_RUN == 0 ]]; then
                existing[$saved_setup_name]=''
                existing[$saved_sums_name]=''
            fi
        fi
    fi
    if [[ $feed_missing == true ]]; then
        # Keep the old recovery floor until the shared assets and deltas are ready.
        latest_write 'Upload shared Latest assets' "${shared_upload[@]}"
    fi
    for asset in "${packages[@]}" "${deferred_full[@]}"; do
        latest_write "Upload Latest package ${asset##*/}" gh release upload latest-main "$asset" --repo "$repo"
        existing[${asset##*/}]=''
    done

    obsolete=$(obsolete_latest_packages "$package_pattern" "${!existing[@]}") || exit 1
    if [[ $feed_missing == false ]]; then
        latest_write 'Upload shared Latest assets' "${shared_upload[@]}"
    fi
    latest_write 'Upload Latest feed' gh release upload latest-main "$feed" --repo "$repo" --clobber
    finish_latest_release
    cleanup_latest_assets "$obsolete" "${!existing[@]}"
    if [[ $DRY_RUN == 0 ]]; then echo "Latest publish completed for $tag."; fi
}

stable_latest=true
if [[ $channel == stable ]]; then
    stable_tags=$(read_or_fail 'Failed to list published stable releases.' gh api "repos/$repo/releases" --paginate --jq '.[] | select(.draft == false and .prerelease == false) | .tag_name') || exit 1
    while IFS= read -r published_tag; do
        [[ -n $published_tag ]] || continue
        if cmp=$(version_cmp "$published_tag" "$tag" 3 "$stable") && [[ $cmp == 1 ]]; then
            stable_latest=false
            break
        fi
    done <<< "$stable_tags"
    echo "Stable latest flag: $stable_latest"
fi

create=(gh release create "$tag" --repo "$repo" --verify-tag --title "$tag" --notes-file "$notes_file" --draft)
upload=(gh release upload "$tag" "${assets[@]}" --repo "$repo")
upload_clobber=(gh release upload "$tag" "${assets[@]}" --repo "$repo" --clobber)
publish_release=(gh release edit "$tag" --repo "$repo" --draft=false --notes-file "$notes_file")
if [[ $channel == stable ]]; then
    create+=("--latest=$stable_latest")
    publish_release+=("--latest=$stable_latest")
else
    create+=(--prerelease --latest=false)
    publish_release+=(--prerelease --latest=false)
fi

versioned_state=rolling-only
if [[ $channel != latest ]]; then
    versioned_lookup_status=0
    versioned_is_draft=$(lookup_or_missing 'release not found' "Failed to look up release $tag." gh release view "$tag" --repo "$repo" --json isDraft --jq .isDraft) || versioned_lookup_status=$?
    case $versioned_lookup_status in
        0)
            if [[ $versioned_is_draft == true ]]; then versioned_state=draft; else versioned_state=published; fi
            ;;
        1) versioned_state=missing ;;
        *) exit 1 ;;
    esac
    echo "Versioned release branch: $versioned_state"
fi

if [[ $channel == latest ]]; then
    # The publish job serializes Latest writes, so read the tag here after acquiring that slot.
    main_status=$(compare_status "$sha" heads/main) || exit 1
    case $main_status in
        ahead|identical) ;;
        behind|diverged)
            echo "Commit $sha is outside main history ($main_status); skipping Latest publish."
            exit 0
            ;;
        *) echo "Unexpected main comparison status: $main_status" >&2; exit 1 ;;
    esac
    latest_tag_exists=$(read_or_fail 'Failed to look up the latest-main tag.' \
        gh api "repos/$repo/git/matching-refs/tags/latest-main" |
        jq -r 'def valid_refs:
            if type == "array" then all(.[]; if type == "object" then (.ref | type) == "string" else false end)
            else false end;
            if valid_refs then any(.[]; .ref == "refs/tags/latest-main")
            else error("Malformed latest-main tag lookup response") end') || exit 1
    latest_status=missing
    case $latest_tag_exists in
        true)
            latest_status=$(compare_status tags/latest-main "$sha") || exit 1
            case $latest_status in
                ahead|identical) ;;
                behind|diverged)
                    echo "Commit $sha is $latest_status relative to latest-main; skipping Latest publish."
                    exit 0
                    ;;
                *) echo "Unexpected latest-main comparison status: $latest_status" >&2; exit 1 ;;
            esac
            ;;
        false) ;;
        *) echo "Unexpected latest-main tag lookup result: $latest_tag_exists" >&2; exit 1 ;;
    esac
elif [[ $DRY_RUN == 1 ]]; then
    echo 'Dry run: skipping remote tag identity check.'
else
    resolved_tag_sha=$(remote_tag_sha) || exit 1
    if [[ $resolved_tag_sha != "$sha" ]]; then
        echo "Remote tag $tag points at $resolved_tag_sha, not $sha; refusing to publish." >&2
        exit 1
    fi
    echo "Remote tag $tag points at $sha."
fi

case $versioned_state in
    missing)
        run_write "${create[@]}"
        run_write "${upload[@]}"
        run_write "${publish_release[@]}"
        ;;
    draft)
        existing_assets=$(read_or_fail "Failed to list assets on draft release $tag." gh release view "$tag" --repo "$repo" --json assets --jq '.assets[].name') || exit 1
        declare -A wanted_asset_names=()
        for asset in "${assets[@]}"; do wanted_asset_names[$(basename -- "$asset")]=1; done
        while IFS= read -r existing_asset; do
            if [[ -n $existing_asset && -z ${wanted_asset_names[$existing_asset]+x} ]]; then
                run_write gh release delete-asset "$tag" "$existing_asset" --repo "$repo" --yes
            fi
        done <<< "$existing_assets"
        run_write "${upload_clobber[@]}"
        run_write "${publish_release[@]}"
        ;;
    published)
        echo "Versioned release $tag is already published; leaving it untouched."
        ;;
esac

if [[ $channel == dev || $channel == latest ]]; then
    rolling_tag=dev
    if [[ $channel == latest ]]; then
        if [[ $DRY_RUN == 0 ]]; then
            readback_dir=$(mktemp -d "$runner_temp/latest-readback.XXXXXXXX")
            trap 'rm -rf -- "$readback_dir"' EXIT
        fi
        rolling_tag=latest-main
    fi
    rolling_prefix="Sidenote $channel "
    rolling_create=(gh release create "$rolling_tag" "${assets[@]}" --repo "$repo" --target "$sha" --title "$rolling_prefix$tag" --notes-file "$notes_file" --prerelease --latest=false)
    rolling_delete=(gh release delete "$rolling_tag" --repo "$repo" --cleanup-tag --yes)
    rolling_lookup_status=0
    rolling_info=$(lookup_or_missing 'release not found' "Failed to look up release $rolling_tag." gh release view "$rolling_tag" --repo "$repo" --json isDraft,name --jq '(.isDraft | tostring) + " " + .name') || rolling_lookup_status=$?
    read -r rolling_draft rolling_name <<<"${rolling_info:-}"
    case $rolling_lookup_status in
        0) rolling_state=exists ;;
        1) rolling_state=missing ;;
        *) exit 1 ;;
    esac
    echo "Rolling $rolling_tag release branch: $rolling_state"
    rolling_replace=1
    # Resume interrupted drafts without comparing release titles.
    if [[ $rolling_state == exists && $rolling_draft != false ]]; then
        echo "Rolling $rolling_tag release is a draft (isDraft=$rolling_draft); replacing it."
    elif [[ $channel == dev && $rolling_state == exists ]]; then
        rolling_version=
        if [[ $rolling_name == "$rolling_prefix"* ]]; then rolling_version=${rolling_name#$rolling_prefix}; fi
        if [[ -n $rolling_version ]] && cmp=$(version_cmp "$rolling_version" "$tag" 4 "$dev"); then
            if [[ $cmp != -1 ]]; then
                rolling_replace=0
                echo "Rolling $rolling_tag release is $rolling_version, the same as or newer than $tag; skipping rolling replacement."
            fi
        else
            echo "Rolling $rolling_tag release name '$rolling_name' has no readable $channel version; treating it as older."
        fi
    fi
    if [[ $channel == latest ]]; then
        if [[ $rolling_state == exists && $rolling_draft != true && $rolling_draft != false ]]; then
            echo "Unexpected Latest draft state: $rolling_draft" >&2
            exit 1
        fi
        if [[ $rolling_state == missing ]]; then
            if [[ $latest_status == identical ]]; then
                echo 'The latest-main tag matches the proved commit, but its release is missing.' >&2
                exit 1
            fi
            # An existing tag still guards against older runs while the draft is prepared.
            latest_write 'Create Latest release' gh release create latest-main --repo "$repo" --target "$sha" --title "$rolling_prefix$tag" \
                --notes-file "$notes_file" --draft --prerelease --latest=false
            rolling_draft=true
        fi
        refresh_latest_release
    elif (( rolling_replace )); then
        # The feed returns 404 between delete and create; the app treats that as a failed check, never a wrong package.
        if [[ $rolling_state == exists ]]; then
            run_write "${rolling_delete[@]}"
        else
            ref_lookup_status=0
            ref_info=$(lookup_or_missing 'not found|404' "Failed to look up git ref tags/$rolling_tag." gh api "repos/$repo/git/ref/tags/$rolling_tag") || ref_lookup_status=$?
            case $ref_lookup_status in
                0)
                    echo "Rolling $rolling_tag tag ref exists without a release; deleting it before create."
                    run_write gh api -X DELETE "repos/$repo/git/refs/tags/$rolling_tag"
                    ;;
                1) ;;
                *) exit 1 ;;
            esac
        fi
        run_write "${rolling_create[@]}"
    fi
fi
