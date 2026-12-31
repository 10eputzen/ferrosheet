#!/usr/bin/env bash
# Writes the winget manifests for one release, ready to copy into a fork of
# microsoft/winget-pkgs:  manifest.sh <version> <setup.exe> <out dir>
# Result: <out dir>/manifests/1/10eputzen/ferrosheet/<version>/*.yaml
set -euo pipefail

version=$1
setup=$2
out=$3

id=10eputzen.ferrosheet
schema=1.28.0
repo=https://github.com/10eputzen/ferrosheet
url="$repo/releases/download/v$version/$(basename "$setup")"
sha=$(sha256sum "$setup" | cut -d ' ' -f 1 | tr '[:lower:]' '[:upper:]')
dir="$out/manifests/1/10eputzen/ferrosheet/$version"
mkdir -p "$dir"

cat > "$dir/$id.yaml" <<YAML
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.version.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schema
YAML

cat > "$dir/$id.installer.yaml" <<YAML
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $version
InstallerLocale: en-US
InstallerType: inno
Scope: user
InstallModes:
- interactive
- silent
- silentWithProgress
UpgradeBehavior: install
FileExtensions:
- xls
- xlsx
- xlsm
- xlsb
- ods
- csv
- tsv
ProductCode: '{DB3DA891-F9FB-4BDE-84A1-DF7CDA9CBBFB}_is1'
Installers:
- Architecture: x64
  InstallerUrl: $url
  InstallerSha256: $sha
ManifestType: installer
ManifestVersion: $schema
YAML

cat > "$dir/$id.locale.en-US.yaml" <<YAML
# yaml-language-server: \$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $version
PackageLocale: en-US
Publisher: 10eputzen
PublisherUrl: https://github.com/10eputzen
PublisherSupportUrl: $repo/issues
PackageName: ferrosheet
PackageUrl: $repo
License: MIT OR Apache-2.0
LicenseUrl: $repo#license
PrivacyUrl: $repo/blob/v$version/README.md#install
ShortDescription: Fast, lightweight spreadsheet viewer and light editor (xls, xlsx, xlsb, ods, csv)
Tags:
- csv
- excel
- ods
- spreadsheet
- viewer
- xlsx
ReleaseNotesUrl: $repo/releases/tag/v$version
ManifestType: defaultLocale
ManifestVersion: $schema
YAML

echo "$dir"
