#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"
version=7.14.0
sha=e03186835022ca02da4aa95e3967b6a3b6d44c2e5f7606e6d5c22466f519c757
file="openapi-generator-cli-$version.jar"
jar=${OPENAPI_GENERATOR_JAR:-${XDG_CACHE_HOME:-$HOME/.cache}/geovoyant/$file}
output=${OUTPUT_DIR:-generated}
case "${1:-all}" in
  all) targets=(go java rust csharp) ;;
  go|java|rust|csharp) targets=("$1") ;;
  *) echo "Usage: $0 [go|java|rust|csharp|all]" >&2; exit 2 ;;
esac

verify() {
  if command -v sha256sum >/dev/null; then
    echo "$sha  $1" | sha256sum -c -
  else
    echo "$sha  $1" | shasum -a 256 -c -
  fi
}
if [[ ! -f $jar ]]; then
  if [[ -n ${OPENAPI_GENERATOR_JAR:-} ]]; then
    echo "Missing OPENAPI_GENERATOR_JAR: $jar" >&2
    exit 1
  fi
  mkdir -p "$(dirname "$jar")"
  temporary=$(mktemp "$jar.XXXXXX")
  trap 'rm -f "$temporary"' EXIT
  curl -fsSL --retry 2 "https://repo.maven.apache.org/maven2/org/openapitools/openapi-generator-cli/$version/$file" -o "$temporary"
  verify "$temporary"
  mv "$temporary" "$jar"
fi
verify "$jar"
cli=(java -Xmx384m -XX:ActiveProcessorCount=2 -Dfile.encoding=UTF-8 -jar "$jar")
"${cli[@]}" validate -i openapi.yaml
version=$(awk '/^  version: / { print $2; exit }' openapi.yaml)
repo=https://github.com/Geovoyant/fast-geocode
for target in "${targets[@]}"; do
  id=fast-geocode
  case "$target" in
    go) id=fast-geocode/clients/go; options=packageName=geocode ;;
    java) options="library=native,groupId=com.geovoyant,artifactId=geocode,artifactVersion=$version,invokerPackage=com.geovoyant.geocode,apiPackage=com.geovoyant.geocode.api,modelPackage=com.geovoyant.geocode.model,openApiNullable=false,artifactUrl=$repo,artifactDescription=Geovoyant geocoding client,developerName=Geovoyant,developerEmail=,developerOrganization=Geovoyant,developerOrganizationUrl=https://geovoyant.com,scmConnection=scm:git:$repo.git,scmDeveloperConnection=scm:git:git@github.com:Geovoyant/fast-geocode.git,scmUrl=$repo,licenseName=Apache-2.0,licenseUrl=https://www.apache.org/licenses/LICENSE-2.0" ;;
    rust) options=packageName=geovoyant_geocode ;;
    csharp) options=packageName=Geovoyant.Geocode,targetFramework=net8.0,licenseId=Apache-2.0,packageGuid={DF6105D2-2F23-4824-A689-1AED7551F652} ;;
  esac
  mkdir -p "$output/$target"
  cp ignore.txt "$output/$target/.openapi-generator-ignore"
  "${cli[@]}" generate -i openapi.yaml -g "$target" -o "$output/$target" \
    --git-user-id Geovoyant --git-repo-id "$id" \
    --global-property apiTests=false,modelTests=false \
    --additional-properties "packageVersion=$version,hideGenerationTimestamp=true,disallowAdditionalPropertiesIfNotPresent=false,$options"
  python3 package_client.py "$target" "$output/$target" "$version"
  if [[ $target == go && -z ${OUTPUT_DIR:-} ]]; then
    mkdir -p ../go
    cp "$output/go/"{*.go,go.mod,README.md,LICENSE} ../go/
  fi
done
