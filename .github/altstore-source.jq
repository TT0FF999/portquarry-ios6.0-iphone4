def version_parts: split(".") | map(tonumber);

def release_summary:
  (.body // "")
  | split("\n")
  | map(gsub("^\\s+|\\s+$"; ""))
  | map(select(length > 0 and (startswith("#") | not)))
  | first // "";

def ios_version($min_os):
  select(.draft == false and .prerelease == false and .published_at != null)
  | select(.tag_name | test("^v[0-9]+\\.[0-9]+\\.[0-9]+$"))
  | . as $release
  | (.tag_name | ltrimstr("v")) as $version
  | .assets[]
  | select(.name == "PortQuarry-\($version)-iOS-arm64-unsigned.ipa" and .state == "uploaded" and .size > 0)
  | {
      version: $version,
      date: $release.published_at[0:10],
      size,
      minOSVersion: (if ($version | version_parts) >= [0, 5, 10] then "16.0" else $min_os end),
      downloadURL: .browser_download_url,
      localizedDescription: ($release | release_summary)
    };

$source[0] as $feed
| $feed.apps[0].versions as $history
| ($history[0].version | version_parts) as $last_manual_version
# Preserve the curated history, including the omission of the 0.2.0 release with the lock screen regression.
| [ .[][]
    | ios_version($history[0].minOSVersion)
    | select((.version | version_parts) > $last_manual_version)
  ]
| ((sort_by(.version | version_parts) | reverse) + $history) as $versions
| $versions[0] as $newest
| $feed
| .apps[0] |= (. + {
    versions: $versions,
    version: $newest.version,
    versionDate: $newest.date,
    versionDescription: $newest.localizedDescription,
    downloadURL: $newest.downloadURL,
    size: $newest.size
  })
