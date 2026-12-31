#!/usr/bin/env bash
# From the repository root: bash tools/package-data.sh DIR TAG OUTPUT
# DIR contains china/rail.db and japan/rail.db built from frozen extracts.
set -euo pipefail
src=${1:?source directory}
tag=${2:?data tag}
out=${3:?new output directory}
[[ "$tag" =~ ^data-v3-[0-9]{8}(-[0-9]+)?$ ]]
rail=${RAIL_BIN:-target/release/rail}
mkdir "$out"
for region in china japan; do
  db="$src/$region/rail.db"
  info=$("$rail" validate --db "$db" --region "$region")
  jq -e '.ok and .index_format == 3 and .data_date and (.source_sha256 | length == 64)' <<< "$info" >/dev/null
  archive="$out/$region.zip"
  zip -q -6 -j "$archive" "$db" docs/data-notice.txt
  unzip -tq "$archive"
  jq --arg url "https://github.com/Sowevo/RailExplorer/releases/download/$tag/$region.zip" \
     --arg sha "$(sha256sum "$archive" | cut -d' ' -f1)" \
     --arg dbsha "$(sha256sum "$db" | cut -d' ' -f1)" \
     --argjson size "$(stat -c %s "$db")" --argjson compressed "$(stat -c %s "$archive")" \
     'del(.database, .ok) + {url: $url, size: $size, compressed_size: $compressed,
      sha256: $sha, database_sha256: $dbsha}' <<< "$info" > "$out/$region.json"
done
(
  cd "$out"
  jq -s '{index_format: 3, regions: (map({key: .region, value: .}) | from_entries)}' \
     china.json japan.json > manifest.json
  sha256sum china.zip japan.zip manifest.json > SHA256SUMS
  sha256sum -c SHA256SUMS
)
