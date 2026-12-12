#!/usr/bin/env bash
# Copyright Amazon.com, Inc. or its affiliates. All Rights Reserved.
# Copyright by contributors to this project.
# SPDX-License-Identifier: (Apache-2.0 OR MIT)
#
# Posts one release-train event to the Slack Workflow webhook in RT_SLACK_WEBHOOK, as the JSON fields
#   {event, title, repo, version, status, reason, link, action}
# that the OpenJD release train's other repositories send. The title starts with the event's emoji; action (the
# command a person runs for an event that needs one) is empty for every event this repository sends. A run outside
# the upstream organization (a fork) prefixes the title with "[fork test]", before the emoji.
#
# Usage: rt_notify.sh <event> <title> <version> <status> <reason> <link>
#        rt_notify.sh released_crates <reason prefix> <reason suffix>
# The second form posts ONE `released` event for every crate in RELEASES_JSON (release-plz's `releases` output, a
# JSON array of {package_name, version, ...}): "Released <repo>: <crate> <version>, ...", linked to the releases
# page. Its version is openjd-model's when that crate was released, else the first crate's.
#
# A notification never fails the release: every outcome exits 0 with a one-line note. The webhook URL is never
# printed and never on a command line (curl reads it from stdin).
set -uo pipefail

event="${1:-}" title="${2:-}" version="${3:-}" status="${4:-}" reason="${5:-}" link="${6:-}"
note() { echo "Slack notification ${event:-unknown}: $1"; exit 0; }

if [ "$event" = released_crates ]; then
  prefix="${2:-}" suffix="${3:-}"
  event=released
  # Only plain crate names and X.Y.Z versions, in release order.
  crates=$(jq -r '.[] | select((.package_name | type) == "string" and (.version | type) == "string")
    | select((.package_name | test("^[a-z0-9_-]{1,64}$")) and (.version | test("^[0-9]{1,9}\\.[0-9]{1,9}\\.[0-9]{1,9}$")))
    | "\(.package_name) \(.version)"' <<<"${RELEASES_JSON:-}" 2>/dev/null) || note "not sent: the releases are not valid"
  [ -n "$crates" ] || note "not sent: no crate was released"
  list=$(paste -sd, <<<"$crates" | sed 's/,/, /g')
  version=$(awk '$1 == "openjd-model" { print $2; exit }' <<<"$crates")
  [ -n "$version" ] || version=$(awk 'NR == 1 { print $2 }' <<<"$crates")
  title="Released ${GITHUB_REPOSITORY#*/}: $list"
  status=released
  reason="$prefix $list$suffix"
  link="${GITHUB_SERVER_URL:-https://github.com}/${GITHUB_REPOSITORY:-}/releases"
fi

case "$event" in
  release_pr_opened) emoji="📦" ;;
  released) emoji="🚀" ;;
  workflow_error) emoji="🚨" ;;
  *) note "not sent: not a release-train event" ;;
esac
url="${RT_SLACK_WEBHOOK:-}"
[ -n "$url" ] || note "not sent: no Slack webhook is configured"
[[ "$url" == https://* && "$url" != *[[:space:]\"\\]* ]] || note "not sent: the Slack webhook is not an https URL"

title="$emoji $title"
owner="${GITHUB_REPOSITORY_OWNER:-${GITHUB_REPOSITORY%%/*}}"
if [ "${owner,,}" != "openjobdescription" ]; then
  title="[fork test] $title"
fi

body=$(jq -cn --arg event "$event" --arg title "$title" --arg repo "${GITHUB_REPOSITORY:-}" \
  --arg version "$version" --arg status "$status" --arg reason "$reason" --arg link "$link" \
  '{event: $event, title: $title, repo: $repo, version: $version, status: $status, reason: $reason, link: $link,
    action: ""}') ||
  note "not sent: the fields are not valid"

code=$(printf 'url = "%s"\n' "$url" |
  curl -K - --silent --output /dev/null --write-out '%{http_code}' --max-time 10 \
    --header 'Content-Type: application/json' --user-agent 'openjd-release-train (+https://github.com/OpenJobDescription)' \
    --data "$body" 2>/dev/null) || note "not sent: the request failed"
if [[ "$code" =~ ^2[0-9][0-9]$ ]]; then
  note "sent (HTTP $code)"
fi
note "not sent: HTTP $code"
